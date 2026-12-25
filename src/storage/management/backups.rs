use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    time::{Duration, UNIX_EPOCH},
};

use super::*;
use crate::files::{self, ArchiveMetadata};

#[derive(Serialize)]
pub struct BackupRow {
    pub id: i64,
    pub size: i64,
    pub stored_ms: i64,
    pub firmware: Option<String>,
}

impl Database {
    #[cfg(test)]
    pub async fn backup_download_count(&self) -> Result<i64> {
        Ok(required(
            &self.connection,
            "SELECT COUNT(*) FROM audit WHERE action='backup-download'",
            (),
        )
        .await?
        .get(0)?)
    }

    pub async fn write_backup(
        &self,
        id: DeviceId,
        uploader: DeviceId,
        meta: ArchiveMetadata,
        bytes: Vec<u8>,
    ) -> Result<bool> {
        let relay = id.to_string();
        let uploader = uploader.to_string();
        let latest = first(
            &self.connection,
            "SELECT id,digest FROM relay_backups WHERE relay_id=?1 ORDER BY id DESC LIMIT 1",
            [&*relay],
        )
        .await?;
        if let Some(row) = latest {
            let previous: String = row.get(1)?;
            if previous == meta.digest {
                self.write_backup_blob(meta.digest, bytes).await?;
                self.connection
                    .execute(
                        "UPDATE relay_backups SET firmware=COALESCE(firmware,?2),schema=COALESCE(schema,?3)
                     WHERE id=?1 AND (firmware IS NULL OR schema IS NULL)",
                        params![row.get::<i64>(0)?, meta.firmware, meta.schema.map(i64::from)],
                    )
                    .await?;
                return Ok(false);
            }
        }
        let size = i64::try_from(bytes.len())?;
        // The storage owner serializes this check with archive writes and pruning. Both the backed-up relay and
        // the authenticated uploader have a quota, so a bridge's uploads are bounded across all its pairings.
        let used: i64 = required(
            &self.connection,
            "SELECT MAX(
                COALESCE((SELECT SUM(size) FROM relay_backups WHERE relay_id=?1),0),
                COALESCE((SELECT SUM(size) FROM relay_backups WHERE uploader_id=?2),0)
             )",
            params![relay.clone(), uploader.clone()],
        )
        .await?
        .get(0)?;
        if used > self.backup_quota_bytes - size {
            return Err(Error::BackupQuota);
        }
        let now = now_ms()?;
        let tx = self.connection.unchecked_transaction().await?;
        tx.execute(
            "INSERT INTO relay_backups(relay_id,digest,size,stored_ms,firmware,schema,uploader_id)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                relay.clone(),
                meta.digest.clone(),
                size,
                now,
                meta.firmware,
                meta.schema.map(i64::from),
                uploader
            ],
        )
        .await?;
        audit(&tx, "relay", "backup-upload", &relay, None, now).await?;
        self.write_backup_blob(meta.digest, bytes).await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn write_backup_blob(&self, digest: String, bytes: Vec<u8>) -> Result<()> {
        let state = self.state_dir.clone();
        tokio::task::spawn_blocking(move || files::durable_blob(&state, "backups", &digest, &bytes)).await??;
        Ok(())
    }

    pub async fn backup_rows(&self, id: DeviceId) -> Result<Vec<BackupRow>> {
        let mut rows = self
            .connection
            .query(
                "SELECT id,size,stored_ms,firmware FROM relay_backups WHERE relay_id=?1 ORDER BY id DESC",
                [id.to_string()],
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(BackupRow {
                id: row.get(0)?,
                size: row.get(1)?,
                stored_ms: row.get(2)?,
                firmware: row.get(3)?,
            });
        }
        Ok(records)
    }

    pub async fn download_backup(&self, relay: DeviceId, id: i64) -> Result<Vec<u8>> {
        let record = required(
            &self.connection,
            "SELECT digest,size FROM relay_backups WHERE relay_id=?1 AND id=?2",
            params![relay.to_string(), id],
        )
        .await?;
        let digest: String = record.get(0)?;
        let size: i64 = record.get(1)?;
        files::fingerprint(&digest)?;
        let path = self.state_dir.join("backups").join(&digest);
        let bytes = tokio::task::spawn_blocking(move || {
            let file = File::open(path)?;
            let mut bytes = Vec::new();
            file.take(managed::MAX_ARCHIVE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() > managed::MAX_ARCHIVE_BYTES
                || i64::try_from(bytes.len())? != size
                || hex::encode(Sha256::digest(&bytes)) != digest
            {
                return Err(Error::Unavailable);
            }
            Ok(bytes)
        })
        .await??;
        audit(
            &self.connection,
            "despot",
            "backup-download",
            &format!("{relay}/{id}"),
            None,
            now_ms()?,
        )
        .await?;
        Ok(bytes)
    }

    pub async fn prune_backups(&self, now: i64, days: u32) -> Result<()> {
        self.journal.check()?;
        let cutoff = now.saturating_sub(i64::from(days) * DAY_MS);
        let tx = self.connection.unchecked_transaction().await?;
        let mut rows = tx
            .query(
                "SELECT b.id, b.relay_id, b.digest, m.epoch,
                    b.id = (SELECT MAX(n.id) FROM relay_backups n WHERE n.relay_id=b.relay_id)
             FROM relay_backups b LEFT JOIN managed_relays m ON m.relay_id=b.relay_id
             WHERE b.stored_ms < ?1",
                [cutoff],
            )
            .await?;
        let mut expired = Vec::new();
        while let Some(row) = rows.next().await? {
            let relay = row.get::<String>(1)?.parse()?;
            let epoch = row.get::<Option<i64>>(3)?;
            let latest = row.get::<i64>(4)? != 0;
            if !latest || !epoch.is_some_and(|epoch| self.journal.permitted(relay, epoch)) {
                expired.push((row.get::<i64>(0)?, row.get::<String>(2)?));
            }
        }
        drop(rows);
        for (id, digest) in expired {
            tx.execute("INSERT OR IGNORE INTO backup_gc VALUES (?1)", [&*digest])
                .await?;
            tx.execute("DELETE FROM relay_backups WHERE id=?1", [id]).await?;
        }
        tx.commit().await?;

        let dir = self.state_dir.join("backups");
        // Pre-history builds left unindexed files behind. Keep those until their file age crosses the cutoff.
        let cutoff_time = UNIX_EPOCH + Duration::from_millis(u64::try_from(cutoff.max(0))?);
        let scan_dir = dir.clone();
        let legacy =
            tokio::task::spawn_blocking(move || expired_unindexed_candidates(&scan_dir, cutoff_time)).await??;
        let mut pending = self.connection.query("SELECT digest FROM backup_gc", ()).await?;
        let mut candidates: std::collections::BTreeSet<_> = legacy.into_iter().collect();
        while let Some(row) = pending.next().await? {
            candidates.insert(row.get::<String>(0)?);
        }
        drop(pending);
        for digest in candidates {
            files::fingerprint(&digest)?;
            if first(
                &self.connection,
                "SELECT 1 FROM relay_backups WHERE digest=?1 LIMIT 1",
                [&*digest],
            )
            .await?
            .is_none()
            {
                let dir = dir.clone();
                let path = dir.join(&digest);
                tokio::task::spawn_blocking(move || match fs::remove_file(path) {
                    Ok(()) => File::open(dir)?.sync_all(),
                    Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                    Err(error) => Err(error),
                })
                .await??;
            }
            self.connection
                .execute("DELETE FROM backup_gc WHERE digest=?1", [&*digest])
                .await?;
        }
        Ok(())
    }
}

fn expired_unindexed_candidates(dir: &Path, cutoff: std::time::SystemTime) -> Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut candidates = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Ok(digest) = entry.file_name().into_string() else {
            continue;
        };
        if files::fingerprint(&digest).is_ok() && entry.file_type()?.is_file() && entry.metadata()?.modified()? < cutoff
        {
            candidates.push(digest);
        }
    }
    Ok(candidates)
}
