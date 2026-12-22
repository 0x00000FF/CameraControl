//! Copies of the database next to the footage: `backup/<name>.dump`, written
//! by pg_dump, and `<name>.dump.json`, which says what is in it. A dump
//! without its description, or not matching it, does not count.
use crate::{
    Error, HoldReason, RecoveryKey, Result, Store,
    crypto::{Cipher, NONCE_LEN, Slot},
    files::DataDir,
    hold::hold_value,
    pg,
    pg::{DatabaseState, supported_schema},
};
use anyhow::{Context, Result as AnyResult, anyhow, bail, ensure};
use chrono::{DateTime, SubsecRound, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, query, query_as, query_scalar};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(crate) const DIR: &str = "backup";
const KEEP: usize = 7;
const LIMIT: Duration = Duration::from_secs(3600);

/// What a database holds, without personal data but administrators' names.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Summary {
    pub schema: i64,
    pub recordings: i64,
    pub passages: i64,
    pub registered: i64,
    pub unregistered: i64,
    /// Period of the recordings.
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    /// When the server last ran on it.
    pub last_seen_at: Option<DateTime<Utc>>,
    pub administrators: Vec<String>,
    /// How many values are encrypted.
    pub encrypted: i64,
    /// Ids in the marker files of its storage directories.
    pub markers: Vec<String>,
    /// A constant sealed with the key, in hex. Tells whether a key fits.
    pub key_check: Option<String>,
}
impl Summary {
    pub fn is_newer(&self) -> bool {
        self.schema > supported_schema()
    }
    pub fn fits(&self, key: &RecoveryKey) -> bool {
        let check = self.key_check.as_deref().and_then(from_hex);
        check.is_some_and(|v| opens(&key.cipher(), &v))
    }
}

pub(crate) fn opens(c: &Cipher, check: &[u8]) -> bool {
    check
        .split_at_checked(NONCE_LEN)
        .is_some_and(|(n, s)| c.open(Slot::Check, n, s).is_ok())
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn from_hex(s: &str) -> Option<Vec<u8>> {
    let digits = s.as_bytes().as_chunks::<2>();
    let byte = |p: &[u8; 2]| u8::from_str_radix(std::str::from_utf8(p).ok()?, 16).ok();
    digits
        .1
        .is_empty()
        .then(|| digits.0.iter().map(byte).collect())?
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub at: DateTime<Utc>,
    /// Of the program that wrote it.
    pub app_version: String,
    pub bytes: u64,
    pub sha256: String,
    #[serde(flatten)]
    pub summary: Summary,
}

#[derive(Debug, Clone)]
pub struct Backup {
    pub name: String,
    pub path: PathBuf,
    pub at: DateTime<Utc>,
    pub bytes: u64,
    /// Complete and unchanged.
    pub ok: bool,
    pub manifest: Option<Manifest>,
}

/// Reads tables that every version has.
pub(crate) async fn summary(c: &mut PgConnection, schema: i64) -> Result<Summary> {
    let (recordings, from, to): (i64, _, _) =
        query_as("SELECT count(*), min(started_at), max(ended_at) FROM recordings")
            .fetch_one(&mut *c)
            .await?;
    let (passages, registered, unregistered, encrypted): (i64, i64, i64, i64) = query_as(
        "SELECT (SELECT count(*) FROM passages), (SELECT count(*) FROM people WHERE registered),
                (SELECT count(*) FROM people WHERE NOT registered AND erased_at IS NULL),
                (SELECT count(*) FROM faces) + (SELECT count(*) FROM totp)
                + (SELECT count(*) FROM passages WHERE face_embedding IS NOT NULL)",
    )
    .fetch_one(&mut *c)
    .await?;
    let check: Option<Vec<u8>> = query_scalar("SELECT value FROM meta WHERE key = 'key_check'")
        .fetch_optional(&mut *c)
        .await?;
    Ok(Summary {
        schema,
        recordings,
        passages,
        registered,
        unregistered,
        from,
        to,
        last_seen_at: query_scalar("SELECT at FROM heartbeat")
            .fetch_optional(&mut *c)
            .await?,
        administrators: query_scalar("SELECT username FROM users ORDER BY id")
            .fetch_all(&mut *c)
            .await?,
        encrypted,
        markers: query_scalar("SELECT marker FROM locations ORDER BY id")
            .fetch_all(&mut *c)
            .await?,
        key_check: check.map(|v| hex(&v)),
    })
}

fn digest_of(path: &Path) -> AnyResult<(u64, String)> {
    let mut f = fs::File::open(path)?;
    let (mut h, mut buf, mut n) = (Sha256::new(), vec![0; 1 << 20], 0);
    loop {
        match f.read(&mut buf)? {
            0 => return Ok((n, hex(&h.finalize()))),
            k => {
                h.update(&buf[..k]);
                n += k as u64;
            }
        }
    }
}

fn description(dump: &Path) -> PathBuf {
    let mut p = dump.as_os_str().to_owned();
    p.push(".json");
    p.into()
}

/// Reads one backup and checks it against its description. Writes nothing.
pub fn read_backup(path: &Path) -> AnyResult<Backup> {
    let meta = fs::metadata(path)?;
    ensure!(meta.is_file(), "not a file");
    let manifest: Option<Manifest> = fs::read(description(path))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    // Reading them all takes a while; remember the outcome.
    static KNOWN: Mutex<Option<HashMap<(PathBuf, u64, i64, i64), String>>> = Mutex::new(None);
    let id = (path.to_owned(), meta.len(), meta.mtime(), meta.mtime_nsec());
    let ok = match &manifest {
        Some(m) if m.format == 1 && m.bytes == meta.len() => {
            let known = KNOWN
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_default()
                .get(&id)
                .cloned();
            let found = match known {
                Some(d) => d,
                None => {
                    let d = digest_of(path)?.1;
                    KNOWN
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_or_insert_default()
                        .insert(id, d.clone());
                    d
                }
            };
            found == m.sha256
        }
        _ => false,
    };
    Ok(Backup {
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        path: path.to_owned(),
        at: manifest.as_ref().map_or_else(
            || meta.modified().map_or(DateTime::UNIX_EPOCH, Into::into),
            |m| m.at,
        ),
        bytes: meta.len(),
        ok,
        manifest,
    })
}

/// Backups in a storage directory, newest first. Writes nothing.
pub fn list_backups(data_dir: &Path) -> AnyResult<Vec<Backup>> {
    let entries = match fs::read_dir(data_dir.join(DIR)) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e).context("reading the backups"),
    };
    let mut out = vec![];
    for e in entries {
        let p = e?.path();
        if p.extension().is_some_and(|x| x == "dump")
            && !p
                .file_name()
                .is_some_and(|n| n.as_encoded_bytes()[0] == b'.')
        {
            out.extend(read_backup(&p));
        }
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.at));
    Ok(out)
}

fn write_synced(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

impl Store {
    /// Backs the database up into the storage directory in use.
    pub async fn backup(&self) -> Result<Backup> {
        self.db()?;
        let l = self.active().await?;
        self.backup_into(&l.dir).await
    }

    pub async fn backups(&self) -> Result<Vec<Backup>> {
        let l = self.active().await?;
        self.blocking(move |_| list_backups(l.dir.root())).await
    }

    /// Works before `init`, also on older schemas.
    pub(crate) async fn backup_into(&self, d: &DataDir) -> Result<Backup> {
        let _one = self.0.backing_up.lock().await;
        let at = Utc::now().trunc_subsecs(3);
        let name = at.format("cctv-%Y%m%dT%H%M%S%3fZ.dump").to_string();
        let dir = d.clone();
        let (dir, tmp, path) = {
            let name = name.clone();
            self.blocking(move |_| {
                dir.ensure_dir(DIR)?;
                let dir = dir.resolve(DIR)?;
                // Left by a crash.
                for e in fs::read_dir(&dir)?.flatten() {
                    let old = e
                        .metadata()
                        .and_then(|m| m.modified())
                        .is_ok_and(|t| t.elapsed().is_ok_and(|t| t > LIMIT * 2));
                    if old && e.file_name().as_encoded_bytes().starts_with(b".tmp-") {
                        let _ = fs::remove_file(e.path());
                    }
                }
                Ok((
                    dir.clone(),
                    dir.join(format!(".tmp-{name}")),
                    dir.join(name),
                ))
            })
            .await?
        };
        let made = tokio::time::timeout(LIMIT, self.dump(at, &tmp)).await;
        let made =
            made.unwrap_or_else(|_| Err(anyhow!("the backup took longer than an hour").into()));
        let t = tmp.clone();
        let result = match made {
            Ok(m) => {
                self.blocking(move |_| {
                    let (said, said_tmp) = (description(&path), description(&t));
                    write_synced(&said_tmp, &serde_json::to_vec_pretty(&m)?)?;
                    fs::rename(&t, &path)?;
                    fs::rename(&said_tmp, &said)?;
                    fs::File::open(&dir)?.sync_all()?;
                    let b = read_backup(&path)?;
                    ensure!(b.ok, "the backup reads back differently");
                    Ok(b)
                })
                .await
            }
            Err(e) => Err(e),
        };
        if result.is_err() {
            let _ = fs::remove_file(description(&tmp));
            let _ = fs::remove_file(&tmp);
        }
        let b = result?;
        tracing::info!(name, bytes = b.bytes, "database backed up");
        if let Err(e) = self.prune_backups(d).await {
            tracing::warn!("old backups not deleted: {e:#}");
        }
        Ok(b)
    }

    async fn dump(&self, at: DateTime<Utc>, tmp: &Path) -> Result<Manifest> {
        // The description and the dump show the same moment.
        let mut tx = self.0.pool.begin().await?;
        query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        query("SET LOCAL idle_in_transaction_session_timeout = 0")
            .execute(&mut *tx)
            .await?;
        let DatabaseState::Ours(applied) = pg::state(&mut tx).await? else {
            return Err(anyhow!("nothing to back up").into());
        };
        let summary = summary(&mut tx, applied.last().copied().unwrap_or(0)).await?;
        let snapshot: String = query_scalar("SELECT pg_export_snapshot()")
            .fetch_one(&mut *tx)
            .await?;

        let write = async {
            let mut cmd = pg::program("pg_dump", Some(&self.0.url))?;
            cmd.args(["--format=custom", "--no-owner", "--no-privileges"])
                .arg(format!("--snapshot={snapshot}"));
            let mut child = pg::start("pg_dump", cmd.stdout(Stdio::piped()))?;
            let mut out = child.stdout.take().context("no output")?;
            let mut f = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(tmp)
                .await?;
            let (mut h, mut buf, mut bytes) = (Sha256::new(), vec![0; 1 << 18], 0u64);
            loop {
                let n = out.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
                f.write_all(&buf[..n]).await?;
                bytes += n as u64;
            }
            pg::finish("pg_dump", child).await?;
            f.flush().await?;
            f.sync_all().await?;

            let mut cmd = pg::program("pg_restore", None)?;
            cmd.arg("--list")
                .stdin(fs::File::open(tmp)?)
                .stdout(Stdio::piped());
            let mut child = pg::start("pg_restore", &mut cmd)?;
            let mut list = String::new();
            child
                .stdout
                .take()
                .context("no output")?
                .read_to_string(&mut list)
                .await?;
            pg::finish("pg_restore", child).await?;
            for table in ["recordings", "passages", "people", "users", "settings"] {
                let row = |l: &str| l.contains(&format!(" TABLE DATA public {table} "));
                ensure!(list.lines().any(row), "the backup lacks the table {table}");
            }
            AnyResult::<_>::Ok((bytes, hex(&h.finalize())))
        };
        let (bytes, sha256) = write.await?;
        tx.commit().await?;
        Ok(Manifest {
            format: 1,
            at,
            app_version: env!("CARGO_PKG_VERSION").into(),
            bytes,
            sha256,
            summary,
        })
    }

    /// Keeps the last ones. After a reinstall, also all from before it.
    async fn prune_backups(&self, d: &DataDir) -> Result<()> {
        let spared = if self.is_ready() {
            self.hold().await?.map(|h| h.since)
        } else {
            Some(Utc::now())
        };
        let d = d.clone();
        self.blocking(move |_| {
            let all = list_backups(d.root())?;
            let recent = all.into_iter().filter(|b| spared.is_none_or(|s| b.at >= s));
            let mut good = 0;
            for b in recent {
                // Broken ones do not take the place of good ones.
                good += usize::from(b.ok);
                if good > KEEP || (!b.ok && good >= KEEP) {
                    d.delete(&format!("{DIR}/{}", b.name))?;
                    d.delete(&format!("{DIR}/{}.json", b.name))?;
                }
            }
            Ok(())
        })
        .await
    }

    /// Copies a backup into an empty database, all or nothing. Automatic
    /// deletion is paused by the same transaction. False if this very backup
    /// is there already.
    pub async fn restore(&self, path: &Path) -> Result<bool> {
        let p = path.to_owned();
        let b = self.blocking(move |_| Ok(read_backup(&p))).await?;
        let b = b.map_err(|_| Error::Conflict("backup_not_found"))?;
        let Some(m) = b.manifest.filter(|_| b.ok) else {
            return Err(Error::Conflict("backup_damaged"));
        };
        if m.summary.is_newer() {
            return Err(Error::Conflict("database_newer"));
        }
        let mut c = self.0.pool.acquire().await?;
        match pg::state(&mut c).await? {
            DatabaseState::Empty => {}
            DatabaseState::Other => return Err(Error::Conflict("database_not_empty")),
            DatabaseState::Ours(_) => {
                let from: Option<Vec<u8>> =
                    query_scalar("SELECT value FROM meta WHERE key = 'restored_from'")
                        .fetch_optional(&mut *c)
                        .await?;
                return if from.as_deref() == Some(m.sha256.as_bytes()) {
                    Ok(false)
                } else {
                    Err(Error::Conflict("database_not_empty"))
                };
            }
        }
        drop(c);
        tokio::time::timeout(LIMIT, self.pour(path, &m))
            .await
            .context("restoring took longer than an hour")??;
        let mut c = self.0.pool.acquire().await?;
        let found = summary(&mut c, m.summary.schema).await?;
        if found != m.summary {
            return Err(
                anyhow!("the restored database differs from the backup's description").into(),
            );
        }
        Ok(true)
    }

    async fn pour(&self, path: &Path, m: &Manifest) -> AnyResult<()> {
        let mut cmd = pg::program("pg_restore", None)?;
        cmd.args(["--no-owner", "--no-privileges", "--file=-"])
            .stdin(fs::File::open(path)?)
            .stdout(Stdio::piped());
        let mut source = pg::start("pg_restore", &mut cmd)?;
        let mut cmd = pg::program("psql", Some(&self.0.url))?;
        cmd.args([
            "--no-psqlrc",
            "--quiet",
            "--set=ON_ERROR_STOP=1",
            "--file=-",
        ])
        .stdin(Stdio::piped());
        let mut target = pg::start("psql", &mut cmd)?;
        let mut from = source.stdout.take().context("no output")?;
        let mut to = target.stdin.take().context("no input")?;
        // Without the COMMIT at the end, whatever goes wrong leaves nothing.
        let feed = async {
            to.write_all(b"BEGIN;\n").await?;
            tokio::io::copy(&mut from, &mut to).await?;
            if let Err(e) = pg::finish("pg_restore", source).await {
                bail!(e);
            }
            // Neither value can hold a quote.
            let hold = hold_value(HoldReason::Reinstalled);
            let tail = format!(
                "\nINSERT INTO public.meta(key, value) VALUES ('retention_hold', convert_to('{hold}', 'UTF8')), \
                 ('restored_from', convert_to('{}', 'UTF8')) \
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value;\nCOMMIT;\n",
                m.sha256
            );
            to.write_all(tail.as_bytes()).await?;
            to.shutdown().await?;
            drop(to);
            AnyResult::<()>::Ok(())
        };
        let (fed, done) = tokio::join!(feed, pg::finish("psql", target));
        // psql's reason explains a broken pipe.
        done?;
        fed
    }
}
