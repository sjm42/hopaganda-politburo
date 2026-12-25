//! Pairing windows the despot opens from Politburo. The despot types the display's code, Politburo sends it to the
//! relay in a `pair` command and keeps only a request row: the code itself is never stored. A display that enrolls in
//! that window comes back through `POST /device/v1/displays/pending` naming the request, and is approved at once.
use hopaganda_proto::{
    managed::{CommandReport, CommandState},
    settings::valid_hostname,
};

use super::policy::{config, policy, publish_displays};
use super::*;

/// How long a `pair` command may wait for delivery before the relay must refuse it.
pub const COMMAND_TTL_MS: i64 = 60_000;
/// The relay's pairing window, plus a margin for clock skew and the display's own scan.
const WINDOW_MS: i64 = 5 * 60_000 + 30_000;
/// An enrolled display whose submission is delayed, for example by a relay without network, is still approved this long
/// after the window. The relay's report already bound the display to the request.
const ENROLLED_GRACE_MS: i64 = 24 * 60 * 60_000;
/// States in which the relay's window may still be open.
const OPEN: &str = "state IN ('sent','opened','failed')";

/// The latest pairing window a relay was asked to open, as its page shows it.
#[derive(Clone, Debug, Serialize)]
pub struct PairingAttempt {
    pub request: i64,
    pub name: String,
    /// `sent`, `opened`, `failed`, `enrolled`, `approved`, `closed`, `expired`, `cancelled` or `refused`. A window
    /// past its deadline without a report reads as `expired`.
    pub state: String,
    pub reason: Option<String>,
    pub failures: i64,
    pub display: Option<String>,
    pub issued_ms: i64,
    pub deadline_ms: i64,
    pub updated_ms: i64,
}

impl PairingAttempt {
    /// The window may still be open, so another one cannot start.
    pub fn open(&self) -> bool {
        matches!(self.state.as_str(), "sent" | "opened" | "failed")
    }
}

impl Database {
    /// Record a new request and return its number and issue time. Refuses while another window may be open.
    pub async fn start_pairing(&self, relay: DeviceId, name: String) -> Result<(u64, i64)> {
        if !self.mqtt_active(relay).await? {
            return Err(Error::Invalid("relay is not enrolled or has been revoked"));
        }
        let key = relay.to_string();
        let now = now_ms()?;
        let tx = self.connection.unchecked_transaction().await?;
        if first(
            &tx,
            &format!("SELECT id FROM pairing_requests WHERE relay_id=?1 AND {OPEN} AND deadline_ms>?2"),
            params![key.clone(), now],
        )
        .await?
        .is_some()
        {
            return Err(Error::Invalid("a pairing window is already open on this relay"));
        }
        tx.execute(
            "INSERT INTO pairing_requests (relay_id,name,state,issued_ms,deadline_ms,updated_ms)
             VALUES (?1, ?2, 'sent', ?3, ?4, ?3)",
            params![key.clone(), name, now, now + COMMAND_TTL_MS + WINDOW_MS],
        )
        .await?;
        let request = tx.last_insert_rowid();
        audit(
            &tx,
            "despot",
            "pairing-requested",
            &format!("{key}/{request}"),
            None,
            now,
        )
        .await?;
        tx.commit().await?;
        Ok((u64::try_from(request)?, now))
    }

    /// Mark the open request cancelled and return its number, for the cancel command.
    pub async fn cancel_pairing(&self, relay: DeviceId) -> Result<Option<u64>> {
        let key = relay.to_string();
        let now = now_ms()?;
        let tx = self.connection.unchecked_transaction().await?;
        let Some(row) = first(
            &tx,
            &format!("SELECT id FROM pairing_requests WHERE relay_id=?1 AND {OPEN} AND deadline_ms>?2"),
            params![key.clone(), now],
        )
        .await?
        else {
            return Ok(None);
        };
        let request: i64 = row.get(0)?;
        tx.execute(
            "UPDATE pairing_requests SET state='cancelled', updated_ms=?2 WHERE id=?1",
            params![request, now],
        )
        .await?;
        audit(
            &tx,
            "despot",
            "pairing-cancelled",
            &format!("{key}/{request}"),
            None,
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(Some(u64::try_from(request)?))
    }

    /// Record a relay's progress report for one of its requests. Reports for another relay's request, an unknown
    /// one or one already settled are ignored.
    pub async fn command_report(&self, relay: DeviceId, report: CommandReport) -> Result<bool> {
        let Ok(request) = i64::try_from(report.request) else {
            return Ok(false);
        };
        let Some(row) = first(
            &self.connection,
            "SELECT state FROM pairing_requests WHERE id=?1 AND relay_id=?2",
            params![request, relay.to_string()],
        )
        .await?
        else {
            return Ok(false);
        };
        if !matches!(
            row.get::<String>(0)?.as_str(),
            "sent" | "opened" | "failed" | "enrolled"
        ) {
            return Ok(false);
        }
        let state = match report.state {
            CommandState::Opened => "opened",
            CommandState::Failed => "failed",
            CommandState::Enrolled => "enrolled",
            CommandState::Closed => "closed",
            CommandState::Expired => "expired",
            CommandState::Cancelled => "cancelled",
            CommandState::Refused => "refused",
        };
        let reason = report.reason.map(crate::pages::wire);
        self.connection
            .execute(
                "UPDATE pairing_requests SET state=?2, reason=?3, failures=?4, display_id=COALESCE(?5, display_id),
                    updated_ms=?6 WHERE id=?1",
                params![
                    request,
                    state,
                    reason,
                    i64::from(report.failures),
                    report.display.map(|d| d.to_string()),
                    now_ms()?
                ],
            )
            .await?;
        Ok(true)
    }

    /// The relay's most recent request, if any.
    pub async fn pairing_attempt(&self, relay: DeviceId) -> Result<Option<PairingAttempt>> {
        let Some(row) = first(
            &self.connection,
            "SELECT id,name,state,reason,failures,display_id,issued_ms,deadline_ms,updated_ms
             FROM pairing_requests WHERE relay_id=?1 ORDER BY id DESC LIMIT 1",
            [relay.to_string()],
        )
        .await?
        else {
            return Ok(None);
        };
        let mut attempt = PairingAttempt {
            request: row.get(0)?,
            name: row.get(1)?,
            state: row.get(2)?,
            reason: row.get(3)?,
            failures: row.get(4)?,
            display: row.get(5)?,
            issued_ms: row.get(6)?,
            deadline_ms: row.get(7)?,
            updated_ms: row.get(8)?,
        };
        if attempt.open() && now_ms()? > attempt.deadline_ms {
            attempt.state = "expired".into();
        }
        Ok(Some(attempt))
    }
}

/// The name a display submitted under `request` should be approved with, if the request is this relay's and still
/// open, or enrolled this display. Each request approves one display.
pub(super) async fn claim(
    conn: &Connection,
    relay: &str,
    request: u64,
    display: &str,
    now: i64,
) -> Result<Option<String>> {
    let Ok(request) = i64::try_from(request) else {
        return Ok(None);
    };
    let Some(row) = first(
        conn,
        "SELECT name,state,deadline_ms,display_id FROM pairing_requests WHERE id=?1 AND relay_id=?2",
        params![request, relay],
    )
    .await?
    else {
        return Ok(None);
    };
    let deadline: i64 = row.get(2)?;
    let enrolled = row.get::<Option<String>>(3)?;
    let valid = match row.get::<String>(1)?.as_str() {
        "sent" | "opened" | "failed" => now <= deadline,
        "enrolled" => match enrolled.as_deref() {
            Some(id) => id == display && now <= deadline + ENROLLED_GRACE_MS,
            None => now <= deadline,
        },
        _ => false,
    };
    Ok(valid.then(|| row.get(0)).transpose()?)
}

/// Accept the displays a relay had when the despot approved its enrollment, under the names they had. One the despot
/// rejected or retired there before keeps that decision, and one approved on another relay stays pending.
pub(super) async fn accept_imported(
    conn: &Connection,
    relay: DeviceId,
    displays: &[managed::DisplayImport],
    now: i64,
) -> Result<()> {
    let key = relay.to_string();
    for entry in displays {
        let display = entry.display.to_string();
        let pending = first(
            conn,
            "SELECT 1 FROM pairings WHERE relay_id=?1 AND display_id=?2 AND decision='pending'
                AND retired_ms IS NULL AND bond IS ?3",
            params![key.clone(), display.clone(), entry.bond.map(|mark| mark.to_string())],
        )
        .await?
        .is_some();
        if pending && accept(conn, relay, &display, &[&entry.name]).await? {
            audit(
                conn,
                "despot",
                "display-accepted",
                &format!("{key}/{display}"),
                None,
                now,
            )
            .await?;
        }
    }
    Ok(())
}

/// Approve a submitted display under the first of `names` that is free and usable, else under its default name.
/// Returns whether it was: not while it is approved on another relay.
async fn accept(conn: &Connection, relay: DeviceId, display: &str, names: &[&str]) -> Result<bool> {
    let key = relay.to_string();
    if first(
        conn,
        "SELECT display_id FROM pairings WHERE display_id=?1 AND relay_id<>?2 AND decision='approved'",
        params![display, key.clone()],
    )
    .await?
    .is_some()
    {
        return Ok(false);
    }
    let mut taken = Vec::new();
    let mut rows = conn
        .query(
            "SELECT name FROM pairings WHERE relay_id=?1 AND display_id<>?2 AND decision='approved'
                AND retired_ms IS NULL",
            params![key.clone(), display],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        taken.push(row.get::<String>(0)?.to_ascii_lowercase());
    }
    let current = policy(conn, relay).await?;
    // Without its Wi-Fi settings, which the despot adds later, there are no settings to try the name with.
    let settings = &current.relay_settings;
    let incomplete = settings.wifi.is_empty() && !settings.wifi_local;
    let name = names
        .iter()
        .find(|name| {
            !name.is_empty()
                && valid_hostname(name)
                && !taken.contains(&name.to_ascii_lowercase())
                && (incomplete || config(relay, &current, settings, 1, 1, std::iter::once(**name)).is_ok())
        })
        .copied()
        .unwrap_or_default();
    conn.execute(
        "UPDATE pairings SET decision='approved', name=?3, retired_ms=NULL WHERE relay_id=?1 AND display_id=?2",
        params![key, display, name],
    )
    .await?;
    Ok(true)
}

/// Approve a display claimed by `request` and close the request. A display approved on another relay stays pending.
/// The name is the despot's, else the one the relay submitted, else the default when both are taken or unusable.
pub(super) async fn approve_claimed(
    conn: &Connection,
    relay: DeviceId,
    display: &str,
    request: u64,
    names: [&str; 2],
    now: i64,
) -> Result<bool> {
    if !accept(conn, relay, display, &names).await? {
        return Ok(false);
    }
    conn.execute(
        "UPDATE pairing_requests SET state='approved', display_id=?2, updated_ms=?3 WHERE id=?1",
        params![i64::try_from(request)?, display, now],
    )
    .await?;
    publish_displays(conn, relay, now).await?;
    audit(
        conn,
        "despot",
        "display-paired",
        &format!("{relay}/{display}"),
        None,
        now,
    )
    .await?;
    Ok(true)
}
