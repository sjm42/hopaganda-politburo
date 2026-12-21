use super::*;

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

pub(in crate::storage) struct Journal {
    file: File,
    revoked: HashMap<DeviceId, (Revocation, bool)>,
    failed: bool,
}

impl Journal {
    pub(in crate::storage) fn open(dir: &Path) -> Result<Self> {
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

    pub(super) fn check(&self) -> Result<()> {
        if self.failed { Err(Error::Unavailable) } else { Ok(()) }
    }

    pub(super) fn epoch(&self, relay: DeviceId) -> i64 {
        self.revoked.get(&relay).map_or(0, |(record, _)| record.epoch)
    }

    pub(super) fn permitted(&self, relay: DeviceId, epoch: i64) -> bool {
        !self.failed && epoch == self.epoch(relay)
    }

    pub(super) fn needs_kick(&self, relay: DeviceId) -> bool {
        self.revoked.get(&relay).is_some_and(|(_, done)| !done)
    }
}

#[derive(Debug, Serialize)]
pub struct RelayRow {
    pub relay: DeviceId,
    /// The hostname the relay's central settings assign, empty for the relay's default.
    pub hostname: String,
    pub site_id: Option<i64>,
    pub model: String,
    /// Firmware and build reported at enrollment.
    pub firmware: String,
    pub build: Option<String>,
    /// Firmware and build from the relay's latest status, when it has sent one.
    pub running: Option<String>,
    pub running_build: Option<String>,
    /// The relay's own Wi-Fi address from its latest status, for a link to its local web interface.
    pub address: Option<std::net::Ipv4Addr>,
    pub fenced: bool,
    pub epoch: i64,
    pub revoked: Option<Revocation>,
    pub kick_pending: bool,
}

impl Database {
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
        self.enrollment.discard(relay);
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

    /// Relays with an assigned hostname first, in hostname order, then the others by ID.
    pub async fn relay_rows(&self) -> Result<Vec<RelayRow>> {
        let mut rows = self
            .connection
            .query(
                "SELECT m.relay_id, m.model, m.firmware, m.fenced, m.epoch, m.build, m.site_id, r.payload, m.settings
                 FROM managed_relays m LEFT JOIN managed_reports r ON r.relay_id=m.relay_id AND r.topic='status'",
                (),
            )
            .await?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next().await? {
            let id = row.get::<String>(0)?.parse()?;
            let epoch = row.get(4)?;
            let revoked = self.journal.revoked.get(&id).filter(|(r, _)| r.epoch > epoch);
            let status = row
                .get::<Option<Vec<u8>>>(7)?
                .and_then(|payload| serde_json::from_slice::<hopaganda_proto::managed::RelayStatus>(&payload).ok());
            let hostname = serde_json::from_str::<serde_json::Value>(&row.get::<String>(8)?)?["hostname"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            entries.push(RelayRow {
                relay: id,
                hostname,
                site_id: row.get(6)?,
                model: row.get(1)?,
                firmware: row.get(2)?,
                build: row.get(5)?,
                address: status.as_ref().and_then(|status| status.address),
                running_build: status.as_ref().and_then(|status| status.build.clone()),
                running: status.map(|status| status.firmware),
                fenced: row.get::<i64>(3)? != 0,
                epoch,
                revoked: revoked.map(|(r, _)| r.clone()),
                kick_pending: revoked.is_some_and(|(_, done)| !done),
            });
        }
        // Named relays first, by hostname regardless of case, then the rest by ID.
        entries.sort_by_cached_key(|row| (row.hostname.is_empty(), row.hostname.to_lowercase(), row.relay.0));
        Ok(entries)
    }

    pub(in crate::storage) fn publication_allowed(&self, id: DeviceId, epoch: Option<i64>) -> bool {
        self.journal.permitted(id, epoch.unwrap_or(0))
    }
}
