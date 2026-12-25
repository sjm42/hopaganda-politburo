use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    future::Future,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    pin::Pin,
    time::{Duration, SystemTime},
};

use hopaganda_proto::{DeviceId, Operation, Target, decode_content};
use serde::Serialize;
use tokio::sync::{mpsc, oneshot};
use turso::{Connection, IntoParams, Row, params};

use crate::{
    content::{self, IfMatch},
    error::{Error, Result},
};

mod management;
pub use management::Kick;
pub use management::{
    Availability, BackupRow, COMMAND_TTL_MS, Channel, CheckIn, Collection, ContentLabel, Delivery, DisplayRow,
    EnrollmentRow, FirmwareEntry, FleetGroup, HOSTNAME_HELP, ImportChoices, LinkSignals, MqttIdentity, PairingAttempt,
    PendingPairing, Policy, RelayRow, Rollout, ServiceAccess, Site, Via, approved_display_status, digest, field_error,
    firmware_rollout, relay_link, service_wifi, version_build,
};

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/001_initial.sql"),
    include_str!("../migrations/002_managed.sql"),
    include_str!("../migrations/003_delivery.sql"),
    include_str!("../migrations/004_backups.sql"),
    include_str!("../migrations/005_display_lifecycle.sql"),
    include_str!("../migrations/006_sites.sql"),
    include_str!("../migrations/007_firmware_latest.sql"),
    include_str!("../migrations/008_pairing_requests.sql"),
    include_str!("../migrations/009_public_addresses.sql"),
    include_str!("../migrations/010_remote_relays.sql"),
    include_str!("../migrations/011_service_wifi.sql"),
    include_str!("../migrations/012_backup_uploaders.sql"),
    include_str!("../migrations/013_display_bonds.sql"),
];
const DAY_MS: i64 = 86_400_000;
pub const DEFAULT_BACKUP_RETENTION_DAYS: u32 = 30;
pub const DEFAULT_BACKUP_QUOTA_BYTES: i64 = 16 * 1024 * 1024;

#[derive(Clone)]
pub struct Storage(mpsc::Sender<Job>);
type Job = Box<dyn for<'a> FnOnce(&'a mut Database) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> + Send>;

impl Storage {
    pub async fn open(state_dir: &Path, daily: bool) -> Result<(Self, tokio::task::JoinHandle<()>)> {
        Self::open_configured(
            state_dir,
            daily.then_some(DEFAULT_BACKUP_RETENTION_DAYS),
            DEFAULT_BACKUP_QUOTA_BYTES,
        )
        .await
    }

    pub async fn open_configured(
        state_dir: &Path,
        backup_days: Option<u32>,
        backup_quota_bytes: i64,
    ) -> Result<(Self, tokio::task::JoinHandle<()>)> {
        if backup_quota_bytes < hopaganda_proto::managed::MAX_ARCHIVE_BYTES as i64 {
            return Err(Error::Invalid("backup_quota_bytes must fit one maximum-size archive"));
        }
        let mut db = Database::open(state_dir, backup_quota_bytes).await?;
        let (sender, mut receiver) = mpsc::channel::<Job>(32);
        let task = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            let mut prune = tokio::time::interval(Duration::from_secs(3600));
            prune.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut last_snapshot = None;
            loop {
                tokio::select! {
                    _ = tick.tick(), if backup_days.is_some() => {
                        match db.daily_snapshot(last_snapshot).await {
                            Ok(day) => last_snapshot = Some(day),
                            Err(Error::NotBootstrapped) => {},
                            Err(error) => tracing::error!(%error, "daily snapshot failed"),
                        }
                    }
                    _ = prune.tick(), if backup_days.is_some() => {
                        if let Some(days) = backup_days
                            && let Err(error) = db.prune_backups_now(days).await
                        {
                            tracing::error!(%error, "backup retention failed");
                        }
                    }
                    job = receiver.recv() => match job {
                        Some(job) => job(&mut db).await,
                        None => break,
                    }
                }
                db.note_changes().await;
            }
        });
        Ok((Self(sender), task))
    }

    pub async fn call<F, T>(&self, f: F) -> Result<T>
    where
        F: for<'a> FnOnce(&'a mut Database) -> Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>> + Send + 'static,
        T: Send + 'static,
    {
        let (send, receive) = oneshot::channel();
        self.0
            .send(Box::new(move |db| {
                Box::pin(async move {
                    let result = f(db).await;
                    let _ = send.send(result);
                })
            }))
            .await
            .map_err(|_| Error::StorageOffline)?;
        receive.await.map_err(|_| Error::StorageOffline)?
    }
}

pub struct Database {
    connection: Connection,
    /// The connection's `total_changes()` when last checked, for the page change counter.
    written: i64,
    state_dir: PathBuf,
    backup_quota_bytes: i64,
    enrollment: management::Enrollments,
    journal: management::Journal,
    /// The POSIX rule relays without a time zone of their own get, empty for UTC.
    server_zone: String,
    _lock: File,
}

#[derive(Debug)]
pub struct Object {
    pub id: i64,
    pub name: String,
    pub operation: Operation<'static>,
    pub version: i64,
    pub updated_ms: i64,
}

#[derive(Serialize)]
pub struct ContentEntry {
    pub id: i64,
    pub name: String,
    pub version: i64,
}

impl Object {
    pub fn etag(&self) -> String {
        format!("\"content-{}-{}\"", self.id, self.version)
    }
}

#[derive(Debug, Serialize)]
pub struct Assignment {
    pub content_id: i64,
    pub revision: i64,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Publication {
    pub relay: String,
    pub generation: i64,
    pub stream: String,
    pub payload: Vec<u8>,
}

impl Database {
    async fn open(path: &Path, backup_quota_bytes: i64) -> Result<Self> {
        DirBuilder::new().recursive(true).mode(0o700).create(path)?;
        let state_dir = path.canonicalize()?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(state_dir.join("owner.lock"))?;
        lock.try_lock().map_err(std::io::Error::from)?;

        let path = state_dir.join("politburo.db");
        let connection = turso::Builder::new_local(path_text(&path)?).build().await?.connect()?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;

        // Turso defaults to WAL. Check the effective settings on the actual writer before using it.
        connection.execute("PRAGMA synchronous=FULL", ()).await?;
        connection.execute("PRAGMA foreign_keys=ON", ()).await?;
        let journal: String = required(&connection, "PRAGMA journal_mode", ()).await?.get(0)?;
        let synchronous: i64 = required(&connection, "PRAGMA synchronous", ()).await?.get(0)?;
        let foreign_keys: i64 = required(&connection, "PRAGMA foreign_keys", ()).await?.get(0)?;
        if !journal.eq_ignore_ascii_case("wal") || synchronous != 2 || foreign_keys != 1 {
            return Err(Error::Invalid(
                "database requires WAL, synchronous=FULL and foreign_keys=ON",
            ));
        }

        let version: i64 = required(&connection, "PRAGMA user_version", ()).await?.get(0)?;
        let applied = usize::try_from(version)?;
        if applied > MIGRATIONS.len() {
            return Err(Error::Schema(version));
        }
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(applied) {
            let tx = connection.unchecked_transaction().await?;
            tx.execute_batch(sql).await?;
            tx.pragma_update("user_version", index + 1).await?;
            tx.commit().await?;
        }
        if !state_dir.join("revocations.jsonl").try_exists()?
            && first(&connection, "SELECT 1 FROM managed_relays LIMIT 1", ())
                .await?
                .is_some()
        {
            return Err(Error::Invalid("revocation journal is missing for an enrolled database"));
        }
        let journal = management::Journal::open(&state_dir)?;
        Ok(Self {
            enrollment: management::Enrollments::new()?,
            journal,
            connection,
            written: 0,
            server_zone: String::new(),
            state_dir,
            backup_quota_bytes,
            _lock: lock,
        })
    }

    /// Move the page change counter when this connection has written since the last check. A failed check counts as
    /// a change, so pages refetch rather than miss one.
    async fn note_changes(&mut self) {
        let total = match first(&self.connection, "SELECT total_changes()", ()).await {
            Ok(Some(row)) => row.get::<i64>(0).ok(),
            _ => None,
        };
        if total != Some(self.written) {
            crate::changes::mark();
        }
        self.written = total.unwrap_or(self.written);
    }

    pub async fn password(&self) -> Result<String> {
        let row = first(
            &self.connection,
            "SELECT password_hash FROM despot WHERE singleton=1",
            (),
        )
        .await?
        .ok_or(Error::NotBootstrapped)?;
        Ok(row.get(0)?)
    }

    pub async fn set_password(&self, hash: String, reset: bool) -> Result<()> {
        let tx = self.connection.unchecked_transaction().await?;
        let sql = if reset {
            "UPDATE despot SET password_hash=?1 WHERE singleton=1"
        } else {
            "INSERT INTO despot VALUES (1, ?1) ON CONFLICT(singleton) DO NOTHING"
        };
        if tx.execute(sql, [hash]).await? == 0 {
            return Err(if reset {
                Error::NotBootstrapped
            } else {
                Error::AlreadyBootstrapped
            });
        }
        audit(
            &tx,
            "console",
            if reset { "password-reset" } else { "bootstrap" },
            "despot",
            None,
            now_ms()?,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn add_relay(&self, id: DeviceId) -> Result<()> {
        let tx = self.connection.unchecked_transaction().await?;
        let id = id.to_string();
        if tx
            .execute("INSERT INTO relays(id) VALUES (?1) ON CONFLICT(id) DO NOTHING", [&*id])
            .await?
            != 0
        {
            audit(&tx, "console", "relay-added", &id, None, now_ms()?).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn object(&self, id: i64) -> Result<Object> {
        fetch_object(&self.connection, id).await
    }

    pub async fn content_entries(&self) -> Result<Vec<ContentEntry>> {
        let mut rows = self
            .connection
            .query("SELECT id, name, version FROM content ORDER BY name, id", ())
            .await?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next().await? {
            entries.push(ContentEntry {
                id: row.get(0)?,
                name: row.get(1)?,
                version: row.get(2)?,
            });
        }
        Ok(entries)
    }

    pub async fn default_content(&self, relay: DeviceId) -> Result<Option<i64>> {
        Ok(required(
            &self.connection,
            "SELECT content_id FROM relays WHERE id=?1",
            [relay.to_string()],
        )
        .await?
        .get(0)?)
    }

    pub async fn check_content_size(&self, operation: &Operation<'static>) -> Result<()> {
        validate_size(&self.connection, operation, now_ms()?).await
    }

    pub async fn create(&self, name: String, operation: Operation<'static>) -> Result<Object> {
        let tx = self.connection.unchecked_transaction().await?;
        let updated_ms = now_ms()?;
        validate(&tx, &operation, updated_ms).await?;
        let stored = serde_json::to_string(&operation)?;
        tx.execute(
            "INSERT INTO content(name, operation, version, updated_ms) VALUES (?1, ?2, 1, ?3)",
            params![name.clone(), stored, updated_ms],
        )
        .await?;
        let id = tx.last_insert_rowid();
        audit(&tx, "despot", "content-created", &id.to_string(), Some(1), updated_ms).await?;
        tx.commit().await?;
        Ok(Object {
            id,
            name,
            operation,
            version: 1,
            updated_ms,
        })
    }

    pub async fn replace(
        &self,
        id: i64,
        condition: IfMatch,
        name: String,
        operation: Operation<'static>,
    ) -> Result<Object> {
        let tx = self.connection.unchecked_transaction().await?;
        let previous = fetch_object(&tx, id).await?;
        if !condition.matches(&previous.etag()) {
            return Err(Error::Stale);
        }
        if name == previous.name && operation == previous.operation {
            tx.commit().await?;
            return Ok(previous);
        }
        let updated_ms = now_ms()?;
        if operation != previous.operation {
            validate(&tx, &operation, updated_ms).await?;
            let mut rows = tx
                .query("SELECT id FROM relays WHERE content_id=?1 ORDER BY id", [id])
                .await?;
            let mut relays = Vec::new();
            while let Some(row) = rows.next().await? {
                relays.push(row.get::<String>(0)?);
            }
            for relay in relays {
                issue(&tx, &relay, &operation, updated_ms).await?;
            }
        }
        let version = previous.version.checked_add(1).ok_or(Error::Exhausted)?;
        tx.execute(
            "UPDATE content SET name=?1, operation=?2, version=?3, updated_ms=?4 WHERE id=?5",
            params![
                name.clone(),
                serde_json::to_string(&operation)?,
                version,
                updated_ms,
                id
            ],
        )
        .await?;
        audit(
            &tx,
            "despot",
            "content-updated",
            &id.to_string(),
            Some(version),
            updated_ms,
        )
        .await?;
        tx.commit().await?;
        Ok(Object {
            id,
            name,
            operation,
            version,
            updated_ms,
        })
    }

    pub async fn assign(&self, relay: DeviceId, id: i64) -> Result<Assignment> {
        let tx = self.connection.unchecked_transaction().await?;
        let key = relay.to_string();
        let row = required(
            &tx,
            "SELECT r.content_id, d.revision FROM relays r LEFT JOIN desired d ON d.relay_id=r.id WHERE r.id=?1",
            [&*key],
        )
        .await?;
        let current: Option<i64> = row.get(0)?;
        let revision: Option<i64> = row.get(1)?;
        if current == Some(id) {
            tx.commit().await?;
            return Ok(Assignment {
                content_id: id,
                revision: revision.ok_or(Error::NotFound)?,
            });
        }

        let object = fetch_object(&tx, id).await?;
        let now = now_ms()?;
        let revision = if let Some(revision) = revision {
            let bytes: Vec<u8> = required(
                &tx,
                "SELECT payload FROM content_revisions WHERE revision=?1",
                [revision],
            )
            .await?
            .get(0)?;
            if decode_content(&bytes, Target::Relay(relay))?.operation == object.operation {
                revision
            } else {
                validate_render(&object.operation).await?;
                issue(&tx, &key, &object.operation, now).await?
            }
        } else {
            validate_render(&object.operation).await?;
            issue(&tx, &key, &object.operation, now).await?
        };
        tx.execute("UPDATE relays SET content_id=?1 WHERE id=?2", params![id, key.clone()])
            .await?;
        audit(&tx, "despot", "default-assigned", &key, Some(revision), now).await?;
        tx.commit().await?;
        Ok(Assignment {
            content_id: id,
            revision,
        })
    }

    pub async fn next_publication(&self) -> Result<Option<Publication>> {
        let mut rows = self
            .connection
            .query(
                "SELECT p.relay_id, p.generation, p.payload, p.stream, m.epoch
             FROM (
                 SELECT o.relay_id, o.generation, r.payload, 'set' AS stream
                 FROM outbox o JOIN content_revisions r ON r.revision=o.generation
                 UNION ALL
                 SELECT o.relay_id, o.generation, r.payload, o.stream
                 FROM managed_outbox o JOIN managed_revisions r
                   ON r.relay_id=o.relay_id AND r.stream=o.stream AND r.revision=o.generation
             ) p LEFT JOIN managed_relays m ON m.relay_id=p.relay_id
             WHERE COALESCE(m.fenced,0)=0 AND (m.via_relay IS NULL OR m.epoch=0)
             ORDER BY p.generation,p.relay_id,p.stream",
                (),
            )
            .await?;
        while let Some(row) = rows.next().await? {
            let relay: String = row.get(0)?;
            if self.publication_allowed(relay.parse()?, row.get(4)?) {
                return Ok(Some(Publication {
                    relay,
                    generation: row.get(1)?,
                    payload: row.get(2)?,
                    stream: row.get(3)?,
                }));
            }
        }
        Ok(None)
    }

    #[cfg(test)]
    pub async fn acknowledge(&self, relay: String, generation: i64) -> Result<()> {
        self.ack_stream(relay, "set".into(), generation).await
    }

    pub async fn ack_stream(&self, relay: String, stream: String, generation: i64) -> Result<()> {
        let tx = self.connection.unchecked_transaction().await?;
        tx.execute(
            "INSERT INTO published_streams VALUES (?1, ?2, ?3, ?4) ON CONFLICT(relay_id, stream)
             DO UPDATE SET revision=excluded.revision, acknowledged_ms=excluded.acknowledged_ms
             WHERE excluded.revision >= published_streams.revision",
            params![relay.clone(), stream.clone(), generation, now_ms()?],
        )
        .await?;
        if stream == "set" {
            tx.execute(
                "DELETE FROM outbox WHERE relay_id=?1 AND generation=?2",
                params![relay, generation],
            )
            .await?;
        } else {
            tx.execute(
                "DELETE FROM managed_outbox WHERE relay_id=?1 AND stream=?2 AND generation=?3",
                params![relay, stream, generation],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn rebuild(&self) -> Result<()> {
        let tx = self.connection.unchecked_transaction().await?;
        tx.execute(
            "INSERT OR REPLACE INTO outbox SELECT relay_id, revision FROM desired",
            (),
        )
        .await?;
        tx.execute(
            "INSERT OR REPLACE INTO managed_outbox SELECT relay_id, stream, revision FROM managed_desired",
            (),
        )
        .await?;
        tx.execute("DELETE FROM managed_reports WHERE topic='availability'", ())
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn accept_report(&self, relay: DeviceId, revision: u64, retained: bool) -> Result<bool> {
        let Ok(revision) = i64::try_from(revision) else {
            return Ok(false);
        };
        let observed = if retained { None } else { Some(now_ms()?) };
        let changed = self
            .connection
            .execute(
                "UPDATE relays SET accepted_revision=?2, accepted_received_ms=?3
                 WHERE id=?1 AND (accepted_revision IS NULL OR accepted_revision < ?2
                    OR (accepted_revision = ?2 AND accepted_received_ms IS NULL AND ?3 IS NOT NULL))
                   AND EXISTS (SELECT 1 FROM content_revisions WHERE relay_id=?1 AND revision=?2)",
                params![relay.to_string(), revision, observed],
            )
            .await?;
        Ok(changed != 0)
    }

    pub async fn snapshot(&self, destination: &Path) -> Result<()> {
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let directory = parent.canonicalize()?;
        if directory == self.state_dir
            && destination
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name == "politburo.db"
                        || name.starts_with("politburo.db-")
                        || name == "owner.lock"
                        || name == "revocations.jsonl"
                })
        {
            return Err(Error::Invalid(
                "snapshot destination conflicts with live database files",
            ));
        }
        let staging = tempfile::Builder::new()
            .prefix(".politburo-incomplete-")
            .tempdir_in(&directory)?;
        let copy = staging.path().join("snapshot.db");
        let literal = path_text(&copy)?;
        // 0.8.4 accepts a literal path only and does not unescape embedded quotes.
        if literal.contains('\'') {
            return Err(Error::Invalid("snapshot directory must not contain a single quote"));
        }
        self.connection.execute(format!("VACUUM INTO '{literal}'"), ()).await?;
        let file = File::open(&copy)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.sync_all()?;
        fs::hard_link(&copy, destination)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    }

    async fn daily_snapshot(&self, last: Option<i64>) -> Result<i64> {
        let day = now_ms()? / DAY_MS;
        if last == Some(day) {
            return Ok(day);
        }
        self.password().await?;
        let dir = self.state_dir.join("snapshots");
        DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        let path = dir.join(format!("politburo-day-{day}.db"));
        if !path.try_exists()? {
            self.snapshot(&path).await?;
            tracing::info!(day, "daily database snapshot published");
        }
        Ok(day)
    }

    async fn prune_backups_now(&self, days: u32) -> Result<()> {
        self.prune_backups(now_ms()?, days).await
    }
}

async fn validate_render(operation: &Operation<'_>) -> Result<()> {
    let owned = operation.clone().into_owned();
    tokio::task::spawn_blocking(move || content::render_operation(&owned).map(|_| ())).await?
}

async fn validate(connection: &Connection, operation: &Operation<'static>, at: i64) -> Result<()> {
    validate_size(connection, operation, at).await?;
    validate_render(operation).await
}

async fn validate_size(connection: &Connection, operation: &Operation<'static>, at: i64) -> Result<()> {
    content::payload(DeviceId([0; 6]), next_revision(connection, at).await?, at, operation)?;
    Ok(())
}

async fn next_revision(connection: &Connection, at: i64) -> Result<i64> {
    let last: i64 = required(
        connection,
        "SELECT last_issued FROM revision_clock WHERE singleton=1",
        (),
    )
    .await?
    .get(0)?;
    policy_revision(at, last)
}

fn policy_revision(at: i64, last: i64) -> Result<i64> {
    i64::try_from(hopaganda_proto::state::next_revision(
        u64::try_from(at)?,
        u64::try_from(last)?,
    ))
    .map_err(|_| Error::Exhausted)
}

async fn issue(connection: &Connection, relay: &str, operation: &Operation<'_>, at: i64) -> Result<i64> {
    let revision = next_revision(connection, at).await?;
    let payload = content::payload(relay.parse()?, revision, at, operation)?;
    connection
        .execute("UPDATE revision_clock SET last_issued=?1 WHERE singleton=1", [revision])
        .await?;
    connection
        .execute(
            "INSERT INTO content_revisions VALUES (?1, ?2, ?3, ?4)",
            params![revision, relay, at, payload],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO desired VALUES (?1, ?2) ON CONFLICT(relay_id) DO UPDATE SET revision=excluded.revision",
            params![relay, revision],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO outbox VALUES (?1, ?2) ON CONFLICT(relay_id) DO UPDATE SET generation=excluded.generation",
            params![relay, revision],
        )
        .await?;
    audit(connection, "despot", "content-issued", relay, Some(revision), at).await?;
    Ok(revision)
}

async fn audit(
    connection: &Connection,
    actor: &str,
    action: &str,
    resource: &str,
    revision: Option<i64>,
    at: i64,
) -> Result<()> {
    connection
        .execute(
            "INSERT INTO audit(actor, action, resource, revision, occurred_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![actor, action, resource, revision, at],
        )
        .await?;
    Ok(())
}

async fn fetch_object(connection: &Connection, id: i64) -> Result<Object> {
    let row = required(
        connection,
        "SELECT name, operation, version, updated_ms FROM content WHERE id=?1",
        [id],
    )
    .await?;
    Ok(Object {
        id,
        name: row.get(0)?,
        operation: serde_json::from_str(&row.get::<String>(1)?)?,
        version: row.get(2)?,
        updated_ms: row.get(3)?,
    })
}

async fn first(connection: &Connection, sql: &str, params: impl IntoParams) -> Result<Option<Row>> {
    Ok(connection.query(sql, params).await?.next().await?)
}

async fn required(connection: &Connection, sql: &str, params: impl IntoParams) -> Result<Row> {
    first(connection, sql, params).await?.ok_or(Error::NotFound)
}

fn path_text(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or(Error::Invalid("database and snapshot paths must be UTF-8"))
}

pub(crate) fn now_ms() -> Result<i64> {
    Ok(i64::try_from(
        SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_millis(),
    )?)
}

#[cfg(test)]
impl Database {
    pub async fn test_clock(&self, revision: i64) -> Result<()> {
        self.connection
            .execute("UPDATE revision_clock SET last_issued=?1", [revision])
            .await?;
        Ok(())
    }

    pub async fn received(&self, relay: DeviceId) -> Result<(Option<i64>, Option<i64>)> {
        let row = required(
            &self.connection,
            "SELECT accepted_revision, accepted_received_ms FROM relays WHERE id=?1",
            [relay.to_string()],
        )
        .await?;
        Ok((row.get(0)?, row.get(1)?))
    }

    pub async fn integrity(&self) -> Result<String> {
        Ok(required(&self.connection, "PRAGMA integrity_check", ()).await?.get(0)?)
    }

    pub async fn interrupt_write(&self) -> Result<()> {
        let tx = self.connection.unchecked_transaction().await?;
        tx.execute("UPDATE content SET name='uncommitted interruption'", ())
            .await?;
        std::process::exit(19);
    }
}

#[cfg(test)]
pub async fn test_issued(store: &Storage, revision: i64) -> Option<u64> {
    let at = store
        .call(move |db| {
            Box::pin(async move {
                Ok(required(
                    &db.connection,
                    "SELECT issued_ms FROM content_revisions WHERE revision=?1",
                    [revision],
                )
                .await?
                .get::<i64>(0)?)
            })
        })
        .await
        .unwrap();
    Some((at / 1000) as u64)
}
