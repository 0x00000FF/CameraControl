use crate::{Error, NewAudit, Result, Store, ms};
use cctv_core::config::Settings;
use chrono::Utc;
use sqlx::{PgConnection, query, query_as, types::Json};

impl Store {
    /// The stored settings and their version; defaults and 0 before the
    /// first change.
    pub async fn settings(&self) -> Result<(Settings, i64)> {
        let row: Option<(Json<Settings>, i64)> =
            query_as("SELECT value, version FROM settings").fetch_optional(self.db()?).await?;
        Ok(row.map(|(s, v)| (s.0, v)).unwrap_or_default())
    }

    /// Replaces version `version` and records it in the audit log. Fails with
    /// `version_conflict` if someone else was faster. Returns the new version.
    pub async fn save_settings(&self, version: i64, s: &Settings, audit: NewAudit) -> Result<i64> {
        let mut tx = self.db()?.begin().await?;
        write_settings(&mut tx, version, s, audit).await?;
        tx.commit().await?;
        Ok(version + 1)
    }
}

pub(crate) async fn write_settings(tx: &mut PgConnection, version: i64, s: &Settings, audit: NewAudit) -> Result<()> {
        let done = if version == 0 {
            query("INSERT INTO settings(version, value) VALUES ($1 + 1, $2) ON CONFLICT DO NOTHING")
        } else {
            query("UPDATE settings SET version = $1 + 1, value = $2 WHERE version = $1")
        }
        .bind(version)
        .bind(Json(s))
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Err(Error::Conflict("version_conflict"));
        }
        crate::evidence::apply_settings(&mut *tx, s).await?;
        query("INSERT INTO audit(at, username, action, detail, ip) VALUES ($1,$2,$3,$4,$5)")
            .bind(ms(Utc::now()))
            .bind(audit.username)
            .bind(audit.action)
            .bind(audit.detail)
            .bind(audit.ip)
            .execute(&mut *tx)
            .await?;
        Ok(())
}
