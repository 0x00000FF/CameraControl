use crate::{Error, Result, Store, crypto::Slot, ms, pool};
use cctv_core::config::BootConfig;
use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgConnection, query, query_as, query_scalar};
use zeroize::Zeroizing;

type Hash = [u8; 32];

#[derive(Debug, Clone, FromRow)]
pub struct User {
    pub id: i64,
    /// Opaque WebAuthn user handle.
    pub handle: [u8; 16],
    pub username: String,
    pub password_hash: String,
    pub totp_enabled: bool,
}

pub struct Totp {
    pub secret: Zeroizing<Vec<u8>>,
    pub last_step: i64,
}

#[derive(Debug, Clone, FromRow)]
pub struct PasskeyRow {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    pub credential: String,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, FromRow)]
pub struct Session {
    pub user_id: i64,
    pub username: String,
    /// Last sign-in or re-authentication.
    pub auth_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, FromRow)]
pub struct AuditEntry {
    pub id: i64,
    pub at: DateTime<Utc>,
    pub username: Option<String>,
    pub action: String,
    pub detail: String,
    pub ip: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct NewAudit {
    pub username: Option<String>,
    pub action: &'static str,
    pub detail: String,
    pub ip: Option<String>,
}

macro_rules! user_where {
    ($cond:literal) => {
        concat!(
            "SELECT id, handle, username, password_hash, \
             EXISTS (SELECT 1 FROM totp WHERE user_id = users.id) AS totp_enabled FROM users WHERE ",
            $cond
        )
    };
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("system randomness: {e}"))?;
    Ok(b)
}

impl Store {
    pub async fn has_users(&self) -> Result<bool> {
        Ok(query_scalar("SELECT EXISTS (SELECT 1 FROM users)")
            .fetch_one(self.db()?)
            .await?)
    }

    /// Fails with `already_set_up` once any user exists.
    pub async fn create_first_user(&self, username: &str, password_hash: &str) -> Result<i64> {
        let mut tx = self.db()?.begin().await?;
        query("LOCK TABLE users IN EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        if query_scalar("SELECT EXISTS (SELECT 1 FROM users)")
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(Error::Conflict("already_set_up"));
        }
        let id = query_scalar(
            "INSERT INTO users(handle, username, password_hash, created_at) VALUES ($1,$2,$3,$4) RETURNING id",
        )
        .bind(random::<16>()?)
        .bind(username)
        .bind(password_hash)
        .bind(ms(Utc::now()))
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn user(&self, username: &str) -> Result<Option<User>> {
        Ok(query_as(user_where!("lower(username) = lower($1)"))
            .bind(username)
            .fetch_optional(self.db()?)
            .await?)
    }

    pub async fn user_by_id(&self, id: i64) -> Result<Option<User>> {
        Ok(query_as(user_where!("id = $1"))
            .bind(id)
            .fetch_optional(self.db()?)
            .await?)
    }

    pub async fn user_by_handle(&self, handle: [u8; 16]) -> Result<Option<User>> {
        Ok(query_as(user_where!("handle = $1"))
            .bind(handle)
            .fetch_optional(self.db()?)
            .await?)
    }

    /// Sets a new password and ends every session but `keep`. Returns the
    /// hashes of the ended ones, as do the other security changes below.
    pub async fn set_password(
        &self,
        user_id: i64,
        password_hash: &str,
        keep: Hash,
    ) -> Result<Vec<Hash>> {
        let mut tx = self.db()?.begin().await?;
        query("UPDATE users SET password_hash = $1 WHERE id = $2")
            .bind(password_hash)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        let ended = end_sessions(&mut tx, user_id, keep).await?;
        tx.commit().await?;
        Ok(ended)
    }

    /// Replaces a hash made with outdated parameters, unless the password
    /// was changed meanwhile.
    pub async fn upgrade_password_hash(&self, user_id: i64, old: &str, new: &str) -> Result<()> {
        query("UPDATE users SET password_hash = $1 WHERE id = $2 AND password_hash = $3")
            .bind(new)
            .bind(user_id)
            .bind(old)
            .execute(self.db()?)
            .await?;
        Ok(())
    }

    pub async fn totp(&self, user_id: i64) -> Result<Option<Totp>> {
        let row: Option<(Vec<u8>, Vec<u8>, i64)> =
            query_as("SELECT nonce, secret, last_step FROM totp WHERE user_id = $1")
                .bind(user_id)
                .fetch_optional(self.db()?)
                .await?;
        let Some((nonce, sealed, last_step)) = row else {
            return Ok(None);
        };
        Ok(Some(Totp {
            secret: self
                .0
                .cipher()?
                .open(Slot::Totp(user_id), &nonce, &sealed)?,
            last_step,
        }))
    }

    /// Turns TOTP on. `step` is that of the confirming code, now spent.
    pub async fn enable_totp(
        &self,
        user_id: i64,
        secret: &[u8],
        step: i64,
        recovery: &[Hash],
        keep: Hash,
    ) -> Result<Vec<Hash>> {
        let (nonce, sealed) = self.0.cipher()?.seal(Slot::Totp(user_id), secret)?;
        let mut tx = self.db()?.begin().await?;
        let new = query(
            "INSERT INTO totp(user_id, nonce, secret, last_step) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
        )
        .bind(user_id)
        .bind(nonce)
        .bind(sealed)
        .bind(step)
        .execute(&mut *tx)
        .await?;
        if new.rows_affected() == 0 {
            return Err(Error::Conflict("totp_already_enabled"));
        }
        replace_recovery(&mut tx, user_id, recovery).await?;
        let ended = end_sessions(&mut tx, user_id, keep).await?;
        tx.commit().await?;
        Ok(ended)
    }

    pub async fn disable_totp(&self, user_id: i64, keep: Hash) -> Result<Vec<Hash>> {
        let mut tx = self.db()?.begin().await?;
        if query("DELETE FROM totp WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 0
        {
            return Err(Error::Conflict("totp_not_enabled"));
        }
        replace_recovery(&mut tx, user_id, &[]).await?;
        let ended = end_sessions(&mut tx, user_id, keep).await?;
        tx.commit().await?;
        Ok(ended)
    }

    /// Marks a time step as used. False if it, or a later one, already was.
    pub async fn spend_totp_step(&self, user_id: i64, step: i64) -> Result<bool> {
        let n = query("UPDATE totp SET last_step = $1 WHERE user_id = $2 AND last_step < $1")
            .bind(step)
            .bind(user_id)
            .execute(self.db()?)
            .await?;
        Ok(n.rows_affected() == 1)
    }

    pub async fn set_recovery_codes(
        &self,
        user_id: i64,
        hashes: &[Hash],
        keep: Hash,
    ) -> Result<Vec<Hash>> {
        let mut tx = self.db()?.begin().await?;
        let on: Option<i64> =
            query_scalar("SELECT user_id FROM totp WHERE user_id = $1 FOR UPDATE")
                .bind(user_id)
                .fetch_optional(&mut *tx)
                .await?;
        if on.is_none() {
            return Err(Error::Conflict("totp_not_enabled"));
        }
        replace_recovery(&mut tx, user_id, hashes).await?;
        let ended = end_sessions(&mut tx, user_id, keep).await?;
        tx.commit().await?;
        Ok(ended)
    }

    /// Uses up a recovery code. False if it does not exist.
    pub async fn spend_recovery_code(&self, user_id: i64, hash: Hash) -> Result<bool> {
        let n = query("DELETE FROM recovery_codes WHERE user_id = $1 AND hash = $2")
            .bind(user_id)
            .bind(hash)
            .execute(self.db()?)
            .await?;
        Ok(n.rows_affected() == 1)
    }

    pub async fn recovery_codes_left(&self, user_id: i64) -> Result<i64> {
        Ok(
            query_scalar("SELECT count(*) FROM recovery_codes WHERE user_id = $1")
                .bind(user_id)
                .fetch_one(self.db()?)
                .await?,
        )
    }

    pub async fn passkeys(&self, user_id: i64) -> Result<Vec<PasskeyRow>> {
        Ok(
            query_as("SELECT * FROM passkeys WHERE user_id = $1 ORDER BY id")
                .bind(user_id)
                .fetch_all(self.db()?)
                .await?,
        )
    }

    pub async fn add_passkey(
        &self,
        user_id: i64,
        name: &str,
        credential_id: &[u8],
        credential: &str,
        keep: Hash,
    ) -> Result<(PasskeyRow, Vec<Hash>)> {
        let mut tx = self.db()?.begin().await?;
        let row = query_as(
            "INSERT INTO passkeys(user_id, name, credential_id, credential, created_at) VALUES ($1,$2,$3,$4,$5)
             ON CONFLICT DO NOTHING RETURNING *",
        )
        .bind(user_id)
        .bind(name)
        .bind(credential_id)
        .bind(credential)
        .bind(ms(Utc::now()))
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict("passkey_exists"))?;
        let ended = end_sessions(&mut tx, user_id, keep).await?;
        tx.commit().await?;
        Ok((row, ended))
    }

    pub async fn rename_passkey(&self, user_id: i64, id: i64, name: &str) -> Result<PasskeyRow> {
        Ok(
            query_as("UPDATE passkeys SET name = $1 WHERE id = $2 AND user_id = $3 RETURNING *")
                .bind(name)
                .bind(id)
                .bind(user_id)
                .fetch_one(self.db()?)
                .await?,
        )
    }

    pub async fn delete_passkey(&self, user_id: i64, id: i64, keep: Hash) -> Result<Vec<Hash>> {
        let mut tx = self.db()?.begin().await?;
        let n = query("DELETE FROM passkeys WHERE id = $1 AND user_id = $2")
            .bind(id)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        if n.rows_affected() == 0 {
            return Err(Error::NotFound);
        }
        let ended = end_sessions(&mut tx, user_id, keep).await?;
        tx.commit().await?;
        Ok(ended)
    }

    /// Records a sign-in and the new signature counter. Compare-and-set, so
    /// that two uses of one counter value cannot both succeed.
    pub async fn use_passkey(&self, id: i64, old: &str, new: &str) -> Result<bool> {
        let n = query("UPDATE passkeys SET credential = $1, last_used_at = $2 WHERE id = $3 AND credential = $4")
            .bind(new)
            .bind(ms(Utc::now()))
            .bind(id)
            .bind(old)
            .execute(self.db()?)
            .await?;
        Ok(n.rows_affected() == 1)
    }

    /// Local recovery, usable while the server runs: a new password, and no
    /// second factor, passkeys or sessions.
    pub async fn reset_auth(cfg: &BootConfig, username: &str, password_hash: &str) -> Result<()> {
        let pool = pool(cfg, 1)?;
        let mut tx = pool.begin().await?;
        let id: i64 = query_scalar(
            "UPDATE users SET password_hash = $1 WHERE lower(username) = lower($2) RETURNING id",
        )
        .bind(password_hash)
        .bind(username)
        .fetch_one(&mut *tx)
        .await?;
        for q in [
            "DELETE FROM totp WHERE user_id = $1",
            "DELETE FROM recovery_codes WHERE user_id = $1",
            "DELETE FROM passkeys WHERE user_id = $1",
            "DELETE FROM sessions WHERE user_id = $1",
        ] {
            query(q).bind(id).execute(&mut *tx).await?;
        }
        query("INSERT INTO audit(at, username, action, detail) VALUES ($1, $2, 'auth_reset', 'reset-auth on the host')")
            .bind(ms(Utc::now()))
            .bind(username)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        pool.close().await;
        Ok(())
    }

    pub async fn create_session(
        &self,
        token_hash: Hash,
        user_id: i64,
        expires_at: DateTime<Utc>,
    ) -> Result<()> {
        query("INSERT INTO sessions(token_hash, user_id, created_at, auth_at, expires_at) VALUES ($1,$2,$3,$3,$4)")
            .bind(token_hash)
            .bind(user_id)
            .bind(ms(Utc::now()))
            .bind(ms(expires_at))
            .execute(self.db()?)
            .await?;
        Ok(())
    }

    /// The session, if it exists and has not expired.
    pub async fn session(&self, token_hash: Hash) -> Result<Option<Session>> {
        Ok(query_as(
            "SELECT s.user_id, u.username, s.auth_at, s.expires_at FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = $1 AND s.expires_at > $2",
        )
        .bind(token_hash)
        .bind(Utc::now())
        .fetch_optional(self.db()?)
        .await?)
    }

    pub async fn mark_authenticated(&self, token_hash: Hash) -> Result<()> {
        query("UPDATE sessions SET auth_at = $1 WHERE token_hash = $2")
            .bind(ms(Utc::now()))
            .bind(token_hash)
            .execute(self.db()?)
            .await?;
        Ok(())
    }

    pub async fn delete_session(&self, token_hash: Hash) -> Result<()> {
        query("DELETE FROM sessions WHERE token_hash = $1")
            .bind(token_hash)
            .execute(self.db()?)
            .await?;
        Ok(())
    }

    /// A random secret that survives restarts, created on first use.
    pub async fn secret(&self, name: &str) -> Result<[u8; 32]> {
        let db = self.db()?;
        query("INSERT INTO meta(key, value) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(name)
            .bind(random::<32>()?)
            .execute(db)
            .await?;
        Ok(query_scalar("SELECT value FROM meta WHERE key = $1")
            .bind(name)
            .fetch_one(db)
            .await?)
    }

    pub async fn audit(&self, a: NewAudit) -> Result<()> {
        query("INSERT INTO audit(at, username, action, detail, ip) VALUES ($1,$2,$3,$4,$5)")
            .bind(ms(Utc::now()))
            .bind(a.username)
            .bind(a.action)
            .bind(a.detail)
            .bind(a.ip)
            .execute(self.db()?)
            .await?;
        Ok(())
    }

    /// Newest first, below id `before`.
    pub async fn audit_log(&self, before: Option<i64>, limit: i64) -> Result<Vec<AuditEntry>> {
        Ok(
            query_as("SELECT * FROM audit WHERE id < $1 ORDER BY id DESC LIMIT $2")
                .bind(before.unwrap_or(i64::MAX))
                .bind(limit)
                .fetch_all(self.db()?)
                .await?,
        )
    }
}

async fn replace_recovery(c: &mut PgConnection, user_id: i64, hashes: &[Hash]) -> Result<()> {
    query("DELETE FROM recovery_codes WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *c)
        .await?;
    for h in hashes {
        query("INSERT INTO recovery_codes(user_id, hash) VALUES ($1,$2)")
            .bind(user_id)
            .bind(h)
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}

async fn end_sessions(c: &mut PgConnection, user_id: i64, keep: Hash) -> Result<Vec<Hash>> {
    Ok(query_scalar(
        "DELETE FROM sessions WHERE user_id = $1 AND token_hash <> $2 RETURNING token_hash",
    )
    .bind(user_id)
    .bind(keep)
    .fetch_all(c)
    .await?)
}
