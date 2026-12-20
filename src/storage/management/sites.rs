use super::*;

#[derive(Serialize)]
pub struct Site {
    pub id: i64,
    pub name: String,
    pub relay_count: i64,
}

fn site_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "Enter a site name of 1–128 bytes without control characters.",
        ));
    }
    Ok(name)
}

async fn ensure_unique(connection: &Connection, name: &str) -> Result<()> {
    if first(connection, "SELECT id FROM sites WHERE name=?1", [name])
        .await?
        .is_some()
    {
        return Err(Error::Conflict("A site with that name already exists."));
    }
    Ok(())
}

impl Database {
    pub async fn sites(&self) -> Result<Vec<Site>> {
        let mut rows = self
            .connection
            .query(
                "SELECT s.id, s.name, (SELECT COUNT(*) FROM managed_relays r WHERE r.site_id=s.id)
                 FROM sites s ORDER BY s.name COLLATE NOCASE, s.name",
                (),
            )
            .await?;
        let mut sites = Vec::new();
        while let Some(row) = rows.next().await? {
            sites.push(Site {
                id: row.get(0)?,
                name: row.get(1)?,
                relay_count: row.get(2)?,
            });
        }
        Ok(sites)
    }

    pub async fn create_site(&self, name: &str) -> Result<()> {
        let name = site_name(name)?;
        let tx = self.connection.unchecked_transaction().await?;
        ensure_unique(&tx, name).await?;
        let now = now_ms()?;
        tx.execute(
            "INSERT INTO sites(name, created_ms) VALUES (?1, ?2)",
            params![name, now],
        )
        .await?;
        let resource = format!("site/{}", tx.last_insert_rowid());
        audit(&tx, "despot", "site-created", &resource, None, now).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn rename_site(&self, id: i64, name: &str) -> Result<()> {
        let name = site_name(name)?;
        let tx = self.connection.unchecked_transaction().await?;
        let current: String = required(&tx, "SELECT name FROM sites WHERE id=?1", [id])
            .await?
            .get(0)?;
        if current == name {
            return Ok(());
        }
        ensure_unique(&tx, name).await?;
        tx.execute("UPDATE sites SET name=?1 WHERE id=?2", params![name, id])
            .await?;
        audit(&tx, "despot", "site-renamed", &format!("site/{id}"), None, now_ms()?).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_site(&self, id: i64) -> Result<()> {
        let tx = self.connection.unchecked_transaction().await?;
        if first(&tx, "SELECT 1 FROM managed_relays WHERE site_id=?1 LIMIT 1", [id])
            .await?
            .is_some()
        {
            return Err(Error::Conflict("Move the assigned relays before deleting this site."));
        }
        if tx.execute("DELETE FROM sites WHERE id=?1", [id]).await? == 0 {
            return Err(Error::NotFound);
        }
        audit(&tx, "despot", "site-deleted", &format!("site/{id}"), None, now_ms()?).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn relay_site(&self, relay: DeviceId) -> Result<Option<i64>> {
        let row = required(
            &self.connection,
            "SELECT site_id FROM managed_relays WHERE relay_id=?1",
            [relay.to_string()],
        )
        .await?;
        Ok(row.get(0)?)
    }

    pub async fn assign_site(&self, relay: DeviceId, site: Option<i64>) -> Result<()> {
        let current = self.relay_site(relay).await?;
        let Some(target) = site.or(current).filter(|_| current != site) else {
            return Ok(());
        };
        let tx = self.connection.unchecked_transaction().await?;
        if let Some(id) = site {
            required(&tx, "SELECT id FROM sites WHERE id=?1", [id]).await?;
        }
        tx.execute(
            "UPDATE managed_relays SET site_id=?1 WHERE relay_id=?2",
            params![site, relay.to_string()],
        )
        .await?;
        let action = if site.is_some() {
            "relay-site-assigned"
        } else {
            "relay-site-unassigned"
        };
        audit(
            &tx,
            "despot",
            action,
            &format!("relay/{relay}/site/{target}"),
            None,
            now_ms()?,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
