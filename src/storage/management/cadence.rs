use super::*;
use hopaganda_proto::{
    managed::{ConfigReported, DisplayStatus, PowerSource},
    settings::{PowerMode, fingerprint},
};

/// The timer settings that the display last proved it holds. This projection carries no credentials.
#[derive(Deserialize, Serialize)]
pub(super) struct Cadence {
    mode: PowerMode,
    battery_s: u32,
    usb_s: u32,
    jitter_s: u32,
}

impl Cadence {
    pub(super) fn deadline_ms(&self, report: &DisplayStatus) -> Option<u64> {
        let interval = match self.mode {
            PowerMode::Battery => self.battery_s,
            PowerMode::Usb => self.usb_s,
            PowerMode::Auto if report.power? == PowerSource::Battery => self.battery_s,
            PowerMode::Auto => self.usb_s,
        };
        let latest_s = u64::from(interval) + u64::from(self.jitter_s);
        Some(report.observed_ms?.saturating_add(latest_s * 1000))
    }
}

pub(super) async fn confirm_cadence(
    tx: &Connection,
    relay: &str,
    name: &str,
    topic: &str,
    report: &DisplayStatus,
) -> Result<()> {
    let Some(held) = report.settings.held.filter(|_| report.settings.adopted()) else {
        return Ok(());
    };
    // These are the current assignment and the two independently reported broker and relay acceptance points.
    // The fingerprint must match the complete, named BLE record before its intervals become evidence. A relay reached
    // over LoRa adds its own Wi-Fi to that record, so there its acceptance of the settings must do.
    let reported = first(
        tx,
        "SELECT payload FROM managed_reports WHERE relay_id=?1 AND topic='config/reported'",
        [relay],
    )
    .await?;
    let accepted = if let Some(row) = reported {
        managed::decode::<ConfigReported>(&row.get::<Vec<u8>>(0)?)?
            .settings
            .revision
            .map(i64::try_from)
            .transpose()?
    } else {
        None
    };
    let mut candidates = tx
        .query(
            "SELECT payload FROM managed_revisions WHERE relay_id=?1 AND stream='config' AND revision IN (
            SELECT revision FROM managed_desired WHERE relay_id=?1 AND stream='config'
            UNION SELECT revision FROM published_streams WHERE relay_id=?1 AND stream='config'
            UNION SELECT ?2
        ) ORDER BY revision DESC",
            params![relay, accepted],
        )
        .await?;
    while let Some(row) = candidates.next().await? {
        // The archive was validated when issued. Its older time-zone or CA syntax does not change the BLE bytes.
        let config: RelayConfig = serde_json::from_slice(&row.get::<Vec<u8>>(0)?)?;
        let completed = config.display_record(name).completed();
        let shown = if config.relay_settings.wifi_local {
            accepted.is_some_and(|revision| u64::try_from(revision) == Ok(config.revision))
        } else {
            fingerprint(&completed.encode()?) == held.0
        };
        if !shown {
            continue;
        }
        let (Some(battery_s), Some(usb_s), Some(jitter_s)) = (
            completed.checkin_battery_s,
            completed.checkin_usb_s,
            completed.checkin_jitter_s,
        ) else {
            return Ok(());
        };
        let cadence = Cadence {
            mode: completed.power_mode.unwrap_or_default(),
            battery_s,
            usb_s,
            jitter_s,
        };
        tx.execute(
            "INSERT INTO display_cadence VALUES (?1,?2,?3)
             ON CONFLICT(relay_id,topic) DO UPDATE SET cadence=excluded.cadence",
            params![relay, topic, serde_json::to_string(&cadence)?],
        )
        .await?;
        break;
    }
    Ok(())
}
