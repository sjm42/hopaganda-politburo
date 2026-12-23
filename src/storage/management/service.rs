//! Firmware for remote relays. LoRa is too slow for it, so they fetch it themselves over Wi-Fi: their own, or the
//! Service Wi-Fi that someone brings along on a visit.
use hopaganda_proto::managed::{Downloads, ServiceWifi, Validate};

use super::enrollment::random;
use super::*;

/// A relay's Service Wi-Fi, for its page.
#[derive(Debug, Default)]
pub struct ServiceAccess {
    /// The default of all remote relays, and the relay's own instead of it.
    pub default: Option<ServiceWifi>,
    pub own: Option<ServiceWifi>,
    pub visited_ms: Option<i64>,
}

impl ServiceAccess {
    /// The network the relay looks for.
    pub fn used(&self) -> Option<&ServiceWifi> {
        self.own.as_ref().or(self.default.as_ref())
    }
}

/// What someone typed: none for an empty name.
pub fn service_wifi(ssid: &str, password: &str) -> Result<Option<ServiceWifi>> {
    if ssid.is_empty() && password.is_empty() {
        return Ok(None);
    }
    let wifi = ServiceWifi {
        ssid: ssid.to_owned(),
        password: password.to_owned(),
    };
    wifi.validate()
        .map_err(|_| Error::Invalid("The Service Wi-Fi needs a name of 1 to 32 bytes and a password of 8 to 63."))?;
    Ok(Some(wifi))
}

async fn default_wifi(conn: &Connection) -> Result<Option<ServiceWifi>> {
    let row = first(conn, "SELECT ssid, password FROM service_wifi", ()).await?;
    row.map(|row| {
        Ok(ServiceWifi {
            ssid: row.get(0)?,
            password: row.get(1)?,
        })
    })
    .transpose()
}

async fn access(conn: &Connection, relay: DeviceId) -> Result<ServiceAccess> {
    let row = required(
        conn,
        "SELECT service_wifi, visited_ms FROM managed_relays WHERE relay_id=?1",
        [relay.to_string()],
    )
    .await?;
    let own = row.get::<Option<String>>(0)?;
    Ok(ServiceAccess {
        default: default_wifi(conn).await?,
        own: own.map(|own| serde_json::from_str(&own)).transpose()?,
        visited_ms: row.get(1)?,
    })
}

/// What a remote relay's settings say about downloads. Its token is made on first use.
pub(super) async fn downloads(conn: &Connection, relay: DeviceId) -> Result<Downloads> {
    let key = relay.to_string();
    let row = required(
        conn,
        "SELECT download_token FROM managed_relays WHERE relay_id=?1",
        [&*key],
    )
    .await?;
    let token = match row.get::<Option<String>>(0)? {
        Some(token) => token,
        None => {
            let token = URL_SAFE_NO_PAD.encode(random()?);
            conn.execute(
                "UPDATE managed_relays SET download_token=?2, download_hash=?3 WHERE relay_id=?1",
                params![key, token.clone(), digest(&token).to_vec()],
            )
            .await?;
            token
        }
    };
    Ok(Downloads {
        token: Secret::new(token)?,
        wifi: access(conn, relay).await?.used().cloned(),
    })
}

impl Database {
    pub async fn default_service_wifi(&self) -> Result<Option<ServiceWifi>> {
        default_wifi(&self.connection).await
    }

    pub async fn service_access(&self, relay: DeviceId) -> Result<ServiceAccess> {
        access(&self.connection, relay).await
    }

    /// Set the Service Wi-Fi of all remote relays without one of their own.
    pub async fn set_default_service_wifi(&self, wifi: Option<ServiceWifi>) -> Result<()> {
        match wifi {
            Some(wifi) => {
                self.connection
                    .execute(
                        "INSERT INTO service_wifi VALUES (1, ?1, ?2)
                         ON CONFLICT(id) DO UPDATE SET ssid=excluded.ssid, password=excluded.password",
                        params![wifi.ssid, wifi.password],
                    )
                    .await?
            }
            None => self.connection.execute("DELETE FROM service_wifi", ()).await?,
        };
        let mut rows = self
            .connection
            .query("SELECT relay_id FROM managed_relays WHERE via_relay IS NOT NULL", ())
            .await?;
        let mut remotes = Vec::<DeviceId>::new();
        while let Some(row) = rows.next().await? {
            remotes.push(row.get::<String>(0)?.parse()?);
        }
        drop(rows);
        for relay in remotes {
            self.refresh_config(relay).await?;
        }
        Ok(())
    }

    /// Give a remote relay a Service Wi-Fi of its own, or the default again.
    pub async fn set_service_wifi(&self, relay: DeviceId, own: Option<ServiceWifi>) -> Result<()> {
        if self.relay_via(relay).await?.is_none() {
            return Err(Error::NotFound);
        }
        let own = own.map(|own| serde_json::to_string(&own)).transpose()?;
        self.connection
            .execute(
                "UPDATE managed_relays SET service_wifi=?2 WHERE relay_id=?1",
                params![relay.to_string(), own],
            )
            .await?;
        self.refresh_config(relay).await
    }

    /// The remote relay a download token belongs to, noting that it is there.
    pub async fn download_identity(&self, secret: [u8; 32]) -> Result<Option<DeviceId>> {
        self.journal.check()?;
        let row = first(
            &self.connection,
            "SELECT relay_id, epoch FROM managed_relays WHERE download_hash=?1 AND via_relay IS NOT NULL",
            [secret.to_vec()],
        )
        .await?;
        let Some(row) = row else { return Ok(None) };
        let key: String = row.get(0)?;
        let relay = key.parse()?;
        if !self.journal.permitted(relay, row.get(1)?) {
            return Ok(None);
        }
        self.connection
            .execute(
                "UPDATE managed_relays SET visited_ms=?2 WHERE relay_id=?1",
                params![key, now_ms()?],
            )
            .await?;
        Ok(Some(relay))
    }
}
