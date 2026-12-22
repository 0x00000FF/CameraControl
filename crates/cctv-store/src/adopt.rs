//! Taking over what an earlier installation left: a database, a storage
//! directory that may have moved, and the key.
use crate::{
    DatabaseState, Error, HoldReason, NewAudit, RecoveryKey, Result, Store, Summary,
    backup::{opens, summary},
    crypto,
    files::DataDir,
    hold::set_hold,
    ms, people, pg, recordings,
    settings::write_settings,
    trash,
};
use anyhow::{Context, anyhow};
use cctv_core::config::Settings;
use chrono::{DateTime, Utc};
use sqlx::{ConnectOptions, Connection, PgConnection, query, query_as, query_scalar, types::Json};
use std::{fs, path::Path, str::FromStr};

/// Finished recordings in a storage directory, by their files alone.
#[derive(Debug, Clone, Default)]
pub struct Footage {
    pub count: u64,
    pub bytes: u64,
    pub oldest_at: Option<DateTime<Utc>>,
    pub newest_at: Option<DateTime<Utc>>,
}

/// The marker and the footage of a directory. Writes nothing.
pub fn inspect_directory(dir: &Path) -> anyhow::Result<(Option<String>, Footage)> {
    let d = DataDir::new(dir.canonicalize()?);
    fs::read_dir(d.root())?;
    Ok((d.marker()?, footage(&d)?))
}

fn footage(d: &DataDir) -> anyhow::Result<Footage> {
    let mut out = Footage::default();
    let mut newest: Option<(DateTime<Utc>, String)> = None;
    for rel in d
        .walk(recordings::DIR)?
        .into_iter()
        .filter(|p| p.ends_with(".mp4"))
    {
        let Ok(meta) = fs::metadata(d.root().join(&rel)) else {
            continue;
        };
        out.count += 1;
        out.bytes += meta.len();
        // Names are enough here; opening every file would take long.
        let Some(t) = recordings::start_from_name(&rel) else {
            continue;
        };
        out.oldest_at = Some(out.oldest_at.map_or(t, |o| o.min(t)));
        if newest.as_ref().is_none_or(|n| t > n.0) {
            newest = Some((t, rel));
        }
    }
    out.newest_at = newest.map(|(t, rel)| {
        recordings::probe(&d.root().join(&rel), &rel).map_or(t, |(start, length)| start + length)
    });
    Ok(out)
}

/// What a database holds, in a read-only transaction. None if it is empty.
pub async fn inspect_database(url: &str) -> Result<Option<Summary>> {
    let bad = || Error::Internal(anyhow!("not a valid PostgreSQL URL"));
    let o = sqlx::postgres::PgConnectOptions::from_str(&pg::readable(url)).map_err(|_| bad())?;
    let o = o
        .application_name("cctv-server inspect")
        .disable_statement_logging();
    let connect = o.connect();
    let late = |_| Error::Unavailable("no answer".into());
    let mut c = tokio::time::timeout(std::time::Duration::from_secs(10), connect)
        .await
        .map_err(late)??;
    let mut tx = c.begin().await?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    match pg::state(&mut tx).await? {
        DatabaseState::Empty => Ok(None),
        DatabaseState::Other => Err(Error::Conflict("database_foreign")),
        DatabaseState::Ours(v) => Ok(Some(
            summary(&mut tx, v.last().copied().unwrap_or(0)).await?,
        )),
    }
}

/// What `adopt` has to know beforehand.
pub struct Found {
    pub empty: bool,
    pub settings: Settings,
    pub version: i64,
}

pub struct Adoption<'a> {
    pub data_dir: &'a Path,
    /// To store, with `data_dir` in it.
    pub settings: &'a Settings,
    pub version: i64,
    pub key: Option<&'a RecoveryKey>,
    /// Without the key, erase what it protects rather than give up.
    pub drop_encrypted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encrypted {
    None,
    Kept,
    Erased,
}

#[derive(Debug, Clone)]
pub struct Adopted {
    pub encrypted: Encrypted,
    /// Values that do not decrypt although the key is right.
    pub damaged: u64,
    /// The key was made just now.
    pub new_key: bool,
}

impl Store {
    /// Before `init`: looks without changing anything.
    pub async fn look(&self) -> Result<Found> {
        let mut c = self.0.pool.acquire().await?;
        match pg::state(&mut c).await? {
            DatabaseState::Empty => {
                return Ok(Found {
                    empty: true,
                    settings: Settings::default(),
                    version: 0,
                });
            }
            DatabaseState::Other => return Err(Error::Conflict("database_foreign")),
            DatabaseState::Ours(v) if v.last().is_some_and(|v| *v > pg::supported_schema()) => {
                return Err(Error::Conflict("database_newer"));
            }
            DatabaseState::Ours(_) => {}
        }
        let row: Option<(Json<Settings>, i64)> = query_as("SELECT value, version FROM settings")
            .fetch_optional(&mut *c)
            .await?;
        let (settings, version) = row.map(|(s, v)| (s.0, v)).unwrap_or_default();
        Ok(Found {
            empty: false,
            settings,
            version,
        })
    }

    /// Before `init`: user name as stored, and password hash.
    pub async fn look_up_user(&self, name: &str) -> Result<Option<(String, String)>> {
        Ok(
            query_as("SELECT username, password_hash FROM users WHERE lower(username) = lower($1)")
                .bind(name)
                .fetch_optional(&self.0.pool)
                .await?,
        )
    }

    /// Before `init`: whether there is any user.
    pub async fn look_for_users(&self) -> Result<bool> {
        Ok(query_scalar("SELECT EXISTS (SELECT 1 FROM users)")
            .fetch_one(&self.0.pool)
            .await?)
    }

    /// Takes over a database that is not empty, instead of `init`, and leaves
    /// the store ready. Automatic deletion is paused before anything else
    /// happens. May be repeated.
    pub async fn adopt(&self, a: Adoption<'_>) -> Result<Adopted> {
        let i = &self.0;
        let (roots, given) = (i.roots.clone(), a.data_dir.to_owned());
        let (dir, marker, footage) = self
            .blocking(move |_| {
                let d = DataDir::new(roots.check_storage(&given)?);
                Ok((d.clone(), d.marker()?, footage(&d)?))
            })
            .await?;
        let real = dir
            .root()
            .to_str()
            .context("the storage path is not UTF-8")?
            .to_owned();
        let mut c = i.pool.acquire().await?;
        let DatabaseState::Ours(applied) = pg::state(&mut c).await? else {
            return Err(Error::Conflict("database_foreign"));
        };
        let known = summary(&mut c, applied.last().copied().unwrap_or(0)).await?;
        if known.is_newer() {
            return Err(Error::Conflict("database_newer"));
        }
        let ours = marker.as_ref().is_some_and(|m| known.markers.contains(m));
        if !ours && !known.markers.is_empty() {
            return Err(Error::Conflict("storage_mismatch"));
        }

        // Which key it will be.
        let check: Option<Vec<u8>> = query_scalar("SELECT value FROM meta WHERE key = 'key_check'")
            .fetch_optional(&mut *c)
            .await?;
        let fits = |k: &RecoveryKey| check.as_ref().is_some_and(|v| opens(&k.cipher(), v));
        let path = i.key_file.clone();
        let present = self.blocking(move |_| crypto::read_key(&path)).await?;
        let (mut encrypted, mut install) = (
            if known.encrypted > 0 {
                Encrypted::Kept
            } else {
                Encrypted::None
            },
            None,
        );
        match (a.key, &present) {
            (Some(k), _) if fits(k) => install = Some(k.clone()),
            // With nothing encrypted any key will do, also none.
            (Some(_), _) if known.encrypted > 0 => {
                return Err(Error::Conflict("recovery_key_wrong"));
            }
            (None, Some(k)) if fits(k) => {}
            (None, _) if known.encrypted > 0 && a.drop_encrypted => encrypted = Encrypted::Erased,
            (None, _) if known.encrypted > 0 => {
                return Err(Error::Conflict("recovery_key_required"));
            }
            _ => {}
        }

        // From here on things change. The pause comes first and by itself.
        let mut tx = c.begin().await?;
        set_hold(&mut tx, HoldReason::Reinstalled).await?;
        tx.commit().await?;
        if let Some(k) = install
            && present.as_ref() != Some(&k)
        {
            let path = i.key_file.clone();
            self.blocking(move |_| crypto::install_key(&path, &k))
                .await?;
        }
        if applied.last().is_some_and(|v| *v < pg::supported_schema()) {
            self.backup_into(&dir).await?;
        }
        self.migrate().await?;

        let mut tx = c.begin().await?;
        if let (true, Some(m)) = (ours, &marker) {
            // Another one may have been there; it is not any more.
            query("UPDATE locations SET path = '/missing/' || marker WHERE path = $1 AND marker <> $2")
                .bind(&real)
                .bind(m)
                .execute(&mut *tx)
                .await?;
            query("UPDATE locations SET path = $1 WHERE marker = $2")
                .bind(&real)
                .bind(m)
                .execute(&mut *tx)
                .await?;
        }
        // What the old system was about to delete waits for the end of the
        // pause, except faces; recordings among it are indexed again.
        query("DELETE FROM trash WHERE path LIKE 'recordings/%'")
            .execute(&mut *tx)
            .await?;
        query("UPDATE trash SET not_before = 'infinity' WHERE NOT starts_with(path, $1)")
            .bind(format!("{}/", people::DIR))
            .execute(&mut *tx)
            .await?;
        if encrypted == Encrypted::Erased {
            erase_encrypted(&mut tx).await?;
        }
        query("DELETE FROM sessions").execute(&mut *tx).await?;
        query(
            "UPDATE evidence e SET state = 'unchecked' FROM recordings r
             WHERE r.location_id = e.location_id AND r.path = e.path",
        )
        .execute(&mut *tx)
        .await?;
        // A backup is older than the last footage; the server ran until then.
        query("UPDATE heartbeat SET at = greatest(at, $1)")
            .bind(footage.newest_at.filter(|t| *t <= Utc::now()).map(ms))
            .execute(&mut *tx)
            .await?;
        let audit = NewAudit {
            username: None,
            action: "adopt",
            detail: "reinstalled with existing data".into(),
            ip: None,
        };
        write_settings(&mut tx, a.version, a.settings, audit).await?;
        tx.commit().await?;
        drop(c);

        let had_key = i.key_file.exists();
        self.init().await?;
        self.configure(a.settings);
        self.use_directory(a.data_dir).await?;
        Ok(Adopted {
            encrypted,
            damaged: self.count_damaged().await?,
            new_key: !had_key,
        })
    }

    async fn count_damaged(&self) -> Result<u64> {
        let db = self.db()?;
        let cipher = self.0.cipher()?;
        let mut bad = 0;
        type Row = (i64, Vec<u8>, Vec<u8>);
        for (q, slot) in [
            (
                "SELECT id, nonce, embedding FROM faces",
                crypto::Slot::Face as fn(i64) -> _,
            ),
            (
                "SELECT user_id, nonce, secret FROM totp",
                crypto::Slot::Totp,
            ),
            (
                "SELECT id, face_nonce, face_embedding FROM passages WHERE face_embedding IS NOT NULL",
                crypto::Slot::Passage,
            ),
        ] {
            let rows: Vec<Row> = query_as(q).fetch_all(db).await?;
            bad += rows
                .iter()
                .filter(|(id, n, s)| cipher.open(slot(*id), n, s).is_err())
                .count() as u64;
        }
        Ok(bad)
    }

    /// The key in use, for safekeeping by the administrator.
    pub async fn recovery_key(&self) -> Result<RecoveryKey> {
        let check: Vec<u8> = query_scalar("SELECT value FROM meta WHERE key = 'key_check'")
            .fetch_one(self.db()?)
            .await?;
        let key = self
            .blocking(|i| crypto::read_key(&i.key_file)?.context("the key file is gone"))
            .await?;
        if !opens(&key.cipher(), &check) {
            return Err(anyhow!("the key file was exchanged since the server started").into());
        }
        Ok(key)
    }
}

/// Face samples and second-factor secrets. Passages keep their pictures,
/// people their names, accounts their passwords and passkeys.
async fn erase_encrypted(c: &mut PgConnection) -> Result<()> {
    let crops: Vec<(i64, String, bool)> = query_as(
        "DELETE FROM faces f USING people p WHERE p.id = f.person_id RETURNING f.location_id, f.crop_path, p.registered",
    )
    .fetch_all(&mut *c)
    .await?;
    let (kept, gone): (Vec<_>, Vec<_>) = crops.into_iter().partition(|f| f.2);
    let files =
        |v: Vec<(i64, String, bool)>| v.into_iter().map(|(l, p, _)| (l, p)).collect::<Vec<_>>();
    trash(c, &files(gone)).await?;
    // Pictures of registered people wait for the end of the pause.
    let kept = files(kept);
    trash(c, &kept).await?;
    let paths: Vec<String> = kept.into_iter().map(|f| f.1).collect();
    query("UPDATE trash SET not_before = 'infinity' WHERE path = ANY($1)")
        .bind(paths)
        .execute(&mut *c)
        .await?;
    query("UPDATE passages SET face_nonce = NULL, face_embedding = NULL, face_model = NULL WHERE face_embedding IS NOT NULL")
        .execute(&mut *c)
        .await?;
    query("DELETE FROM totp").execute(&mut *c).await?;
    query("DELETE FROM meta WHERE key = 'key_check'")
        .execute(c)
        .await?;
    Ok(())
}
