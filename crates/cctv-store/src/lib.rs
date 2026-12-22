//! PostgreSQL index, encrypted face gallery and files of the CCTV system.
//!
//! [`Store::open`] works without the database; [`Store::init`] needs it. Until
//! that has succeeded, and whenever the database is away, calls fail with
//! [`Error::Unavailable`]. Footage goes to the directory given to
//! [`Store::use_directory`]; without one, or while it is not mounted, calls
//! that need it fail with [`Error::StorageUnavailable`]. Files are read and written on the blocking pool.
// Rows are read as tuples right below the query that names their columns.
#![allow(clippy::type_complexity)]

mod accounts;
mod adopt;
mod backup;
mod crypto;
mod evidence;
mod files;
mod hold;
mod labels;
mod locations;
mod passages;
mod people;
mod pg;
mod recordings;
mod retention;
mod roots;
mod settings;
mod timeline;
mod tracks;

pub use accounts::{AuditEntry, NewAudit, PasskeyRow, Session, Totp, User};
pub use adopt::{
    Adopted, Adoption, Encrypted, Footage, Found, inspect_database, inspect_directory,
};
pub use backup::{Backup, Manifest, Summary, list_backups, read_backup};
pub use crypto::RecoveryKey;
pub use evidence::{
    Evidence, Hashed, Integrity, IntegrityCheck, Sha256, Stamp, StampJob, StampState, ToHash,
};
pub use files::Disk;
pub use hold::{Hold, HoldReason, WouldDelete};
pub use labels::{LABEL_COLORS, Label};
pub use locations::Space;
pub use locations::StorageState;
pub use passages::{PassageFilter, PassageKind, PassagePatch, PassageRow, PersonRef, Today};
pub use people::{FaceRow, PeopleFilter, PersonRow};
pub use pg::{DatabaseState, supported_schema, use_client_programs};
pub use recordings::{RecordingRow, RecordingStats};
pub use roots::{Directory, PathError, Roots, Volume};
pub use timeline::{
    MotionReason, MotionSpan, OutageKind, PREVIEW_SECONDS, Span, Timeline, TimelinePassage,
};
pub use tracks::{TrackChunk, TrackPerson, TrackPoint, TrackRow};
pub use zeroize::Zeroizing;

use anyhow::{Result as AnyResult, anyhow, ensure};
use arc_swap::{ArcSwap, ArcSwapOption};
use cctv_core::{
    Gallery,
    config::{BootConfig, Settings},
};
use chrono::{DateTime, Duration, SubsecRound, Utc};
use sqlx::{
    ConnectOptions, PgConnection, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
    query, query_scalar,
};
use std::{
    collections::HashMap,
    path::PathBuf,
    str::FromStr,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// Names the model behind `cctv_core::Embedding`. To be changed together with
/// the one in cctv-vision: only embeddings of the same model are compared.
pub const FACE_MODEL: &str = "sface_2021dec";

static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!();

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not found")]
    NotFound,
    /// The request does not fit the current state. The code is stable.
    #[error("{0}")]
    Conflict(&'static str),
    /// The database cannot be reached. Worth retrying.
    #[error("database unavailable: {0}")]
    Unavailable(String),
    /// No storage directory is chosen, or its disk is not mounted.
    #[error("storage unavailable: {0}")]
    StorageUnavailable(String),
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}
impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        use sqlx::Error as E;
        match &e {
            E::RowNotFound => Error::NotFound,
            E::Io(_)
            | E::Tls(_)
            | E::Protocol(_)
            | E::PoolTimedOut
            | E::PoolClosed
            | E::WorkerCrashed => Error::Unavailable(e.to_string()),
            // Connection trouble, resources, shutdown and startup, read-only standby.
            E::Database(d)
                if d.code().is_some_and(|c| {
                    ["08", "53", "57P"].iter().any(|p| c.starts_with(p))
                        || c == "57014"
                        || c == "25006"
                }) =>
            {
                Error::Unavailable(e.to_string())
            }
            _ => Error::Internal(e.into()),
        }
    }
}
pub type Result<T> = std::result::Result<T, Error>;

/// Name and status of a person, for labelling tracks without a query.
#[derive(Debug, Clone)]
pub struct PersonLabel {
    pub name: Option<String>,
    pub temp_no: Option<i64>,
    pub registered: bool,
    /// Colour of the first label.
    pub color: Option<String>,
}

pub(crate) struct Inner {
    pub(crate) roots: Roots,
    pub(crate) locations: ArcSwap<locations::Locations>,
    /// Where new files go.
    pub(crate) active: ArcSwapOption<locations::Location>,
    key_file: PathBuf,
    cipher: OnceLock<crypto::Cipher>,
    pool: PgPool,
    /// Never to be shown.
    pub(crate) url: String,
    /// Of the embeddings vision delivers.
    pub(crate) model: String,
    pub(crate) backing_up: tokio::sync::Mutex<()>,
    broken: std::sync::atomic::AtomicUsize,
    ready: AtomicBool,
    /// Serialises changes to people and faces, so that the published gallery
    /// always follows commit order.
    people: tokio::sync::Mutex<()>,
    gallery: Gallery,
    directory: ArcSwap<HashMap<i64, PersonLabel>>,
    pub(crate) limits: ArcSwap<Limits>,
    /// Free space to report instead of the real one, for tests.
    pub(crate) pretended_free: ArcSwapOption<u64>,
}

/// What the store needs of [`Settings`].
pub(crate) struct Limits {
    pub match_threshold: f32,
    pub unknown_ttl: Duration,
    pub retention: Duration,
    pub min_free: u64,
}
impl From<&Settings> for Limits {
    fn from(s: &Settings) -> Self {
        Self {
            match_threshold: s.vision.match_threshold,
            unknown_ttl: Duration::hours(s.storage.unknown_face_ttl_hours.into()),
            retention: Duration::days(s.storage.retention_days.into()),
            min_free: s.storage.min_free_gb.saturating_mul(1_000_000_000),
        }
    }
}

#[derive(Clone)]
pub struct Store(Arc<Inner>);

/// Never put the URL or this error's source in a log line: it may hold a password.
fn pool(cfg: &BootConfig, max: u32) -> AnyResult<PgPool> {
    let opts = PgConnectOptions::from_str(&pg::readable(&cfg.database.url))
        .map_err(|_| anyhow!("database.url is not a valid PostgreSQL URL"))?
        .application_name("cctv-server")
        .options([
            ("statement_timeout", "20s"),
            ("lock_timeout", "10s"),
            ("idle_in_transaction_session_timeout", "30s"),
        ])
        .disable_statement_logging();
    Ok(PgPoolOptions::new()
        .max_connections(max)
        .acquire_timeout(std::time::Duration::from_secs(3))
        .connect_lazy_with(opts))
}

impl Store {
    /// Does not touch the database yet. Must run inside a Tokio runtime.
    pub fn open(cfg: &BootConfig) -> AnyResult<Self> {
        Self::open_with_model(cfg, FACE_MODEL)
    }

    pub fn open_with_model(cfg: &BootConfig, model: &str) -> AnyResult<Self> {
        Ok(Self(Arc::new(Inner {
            roots: Roots::new(cfg.storage_roots.clone()),
            locations: Default::default(),
            active: Default::default(),
            key_file: cfg.key_file.clone(),
            cipher: OnceLock::new(),
            pool: pool(cfg, 12)?,
            url: cfg.database.url.clone(),
            model: model.to_owned(),
            backing_up: Default::default(),
            broken: Default::default(),
            ready: AtomicBool::new(false),
            people: Default::default(),
            gallery: Arc::new(ArcSwap::from_pointee(vec![])),
            directory: ArcSwap::default(),
            limits: ArcSwap::from_pointee(Limits::from(&Settings::default())),
            pretended_free: ArcSwapOption::empty(),
        })))
    }

    /// Applies retention and recognition settings.
    pub fn configure(&self, s: &Settings) {
        self.0.limits.store(Arc::new(s.into()));
    }

    pub fn roots(&self) -> &Roots {
        &self.0.roots
    }

    /// Migrates the database, checks that the key belongs to it, and loads
    /// the gallery. `Unavailable` means try again; any other error is final
    /// and the server must not run. Call `configure` before upkeep starts.
    pub async fn init(&self) -> Result<()> {
        let i = &self.0;
        // A first plain connection, so that "database away" is told apart
        // from a failing migration.
        drop(i.pool.acquire().await?);
        self.back_up_before_migration().await?;
        self.migrate().await?;
        i.load_key().await?;
        let mut c = i.pool.acquire().await?;
        let g = i.load_gallery(&mut c).await?;
        i.publish(g);
        drop(c);
        self.load_locations().await?;
        i.ready.store(true, Ordering::Release);
        Ok(())
    }

    async fn migrate(&self) -> Result<()> {
        MIGRATIONS.run(&self.0.pool).await.map_err(|e| match e {
            sqlx::migrate::MigrateError::Execute(e) => Error::from(e),
            e => Error::Internal(anyhow!(e).context("migrating the database")),
        })
    }

    /// An older database is copied before it is changed, unless no storage
    /// directory is there to take the copy.
    async fn back_up_before_migration(&self) -> Result<()> {
        let mut c = self.0.pool.acquire().await?;
        match pg::state(&mut c).await? {
            DatabaseState::Empty => return Ok(()),
            DatabaseState::Other => return Err(Error::Conflict("database_foreign")),
            DatabaseState::Ours(v) => match v.last().map(|v| v.cmp(&supported_schema())) {
                Some(std::cmp::Ordering::Greater) => return Err(Error::Conflict("database_newer")),
                Some(std::cmp::Ordering::Less) => {}
                _ => return Ok(()),
            },
        }
        let dir: Option<String> =
            query_scalar("SELECT value->'storage'->>'data_dir' FROM settings")
                .fetch_optional(&mut *c)
                .await?
                .flatten();
        drop(c);
        self.load_locations().await?;
        let l = self.blocking(move |i| {
            let real = dir.and_then(|d| std::path::Path::new(&d).canonicalize().ok());
            Ok(i.locations
                .load()
                .values()
                .find(|l| real.as_deref() == Some(l.dir.root()) && l.is_present())
                .cloned())
        });
        match l.await? {
            Some(l) => match self.backup_into(&l.dir).await {
                Err(Error::Internal(e)) => Err(Error::Internal(
                    e.context("no backup, hence no upgrade of the database"),
                )),
                r => r.map(drop),
            },
            None => {
                tracing::warn!(
                    "upgrading the database without a backup: no storage directory is available"
                );
                Ok(())
            }
        }
    }

    pub fn is_ready(&self) -> bool {
        self.0.ready.load(Ordering::Acquire)
    }

    /// Shared with the vision thread; replaced on every change.
    pub fn gallery(&self) -> Gallery {
        self.0.gallery.clone()
    }

    pub fn label(&self, person_id: i64) -> Option<PersonLabel> {
        self.0.directory.load().get(&person_id).cloned()
    }

    pub async fn close(&self) {
        self.0.pool.close().await;
    }

    pub(crate) fn db(&self) -> Result<&PgPool> {
        self.0.db()
    }

    pub(crate) async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Inner) -> AnyResult<T> + Send + 'static,
    ) -> Result<T> {
        let i = self.0.clone();
        Ok(tokio::task::spawn_blocking(move || f(&i))
            .await
            .map_err(|e| Error::Internal(e.into()))??)
    }

    /// Starts a change to people or faces. Finish it with [`PeopleTx::commit`].
    pub(crate) async fn people_tx(&self) -> Result<PeopleTx<'_>> {
        let guard = self.0.people.lock().await;
        Ok(PeopleTx {
            store: self,
            tx: self.db()?.begin().await?,
            _guard: guard,
        })
    }

    /// Reads a file named by the database. The row may outlive the file for
    /// a moment, so a missing one is `NotFound`.
    pub(crate) async fn file(&self, at: Option<FileRef>) -> Result<Vec<u8>> {
        let (location, rel) = at.ok_or(Error::NotFound)?;
        let l = self.location(location).await?;
        self.blocking(move |_| l.dir.read(&rel))
            .await
            .map_err(not_found_if_missing)
    }
}

/// Location id and relative path.
pub(crate) type FileRef = (i64, String);

pub(crate) fn not_found_if_missing(e: Error) -> Error {
    match e {
        Error::Internal(e) if files::is_not_found(&e) => Error::NotFound,
        e => e,
    }
}

pub(crate) struct PeopleTx<'a> {
    store: &'a Store,
    pub tx: sqlx::Transaction<'static, sqlx::Postgres>,
    _guard: tokio::sync::MutexGuard<'a, ()>,
}
impl PeopleTx<'_> {
    /// Commits, publishes the new gallery and deletes files no longer used.
    pub async fn commit(mut self) -> Result<()> {
        let i = &self.store.0;
        // Read before the commit: afterwards nothing may fail any more.
        let g = i.load_gallery(&mut self.tx).await?;
        self.tx.commit().await?;
        i.publish(g);
        drop(self._guard);
        if let Err(e) = self.store.empty_trash().await {
            tracing::error!(
                error = format!("{e:#}"),
                "could not delete files; will retry"
            );
        }
        Ok(())
    }
}

type Loaded = (Vec<cctv_core::GalleryEntry>, HashMap<i64, PersonLabel>);

impl Inner {
    pub(crate) fn db(&self) -> Result<&PgPool> {
        if self.ready.load(Ordering::Acquire) {
            Ok(&self.pool)
        } else {
            Err(Error::Unavailable("not initialised yet".into()))
        }
    }

    pub(crate) fn cipher(&self) -> Result<&crypto::Cipher> {
        self.cipher
            .get()
            .ok_or_else(|| Error::Unavailable("key not loaded yet".into()))
    }

    fn publish(&self, (gallery, directory): Loaded) {
        self.directory.store(Arc::new(directory));
        self.gallery.store(Arc::new(gallery));
    }

    async fn load_key(&self) -> Result<()> {
        let encrypted: i64 = query_scalar(
            "SELECT (SELECT count(*) FROM faces) + (SELECT count(*) FROM totp)
                  + (SELECT count(*) FROM passages WHERE face_embedding IS NOT NULL)",
        )
        .fetch_one(&self.pool)
        .await?;
        let shown = self.key_file.display();
        let cipher = match crypto::Cipher::load(&self.key_file)? {
            Some(c) => c,
            None if encrypted > 0 => {
                return Err(Error::Internal(anyhow!(
                    "key file {shown} is missing but {encrypted} encrypted records exist; restore the key from its backup"
                )));
            }
            None => crypto::Cipher::create(&self.key_file)?,
        };
        // A sealed constant tells a wrong key from a damaged row.
        let check: Option<Vec<u8>> = query_scalar("SELECT value FROM meta WHERE key = 'key_check'")
            .fetch_optional(&self.pool)
            .await?;
        let good = check.is_some_and(|v| backup::opens(&cipher, &v));
        if !good {
            if encrypted > 0 {
                return Err(Error::Internal(anyhow!(
                    "key file {shown} is not the key that encrypted the {encrypted} existing records; restore the right one"
                )));
            }
            let (nonce, sealed) = cipher.seal(crypto::Slot::Check, b"cctv")?;
            query(
                "INSERT INTO meta(key, value) VALUES ('key_check', $1)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            )
            .bind([&nonce[..], &sealed].concat())
            .execute(&self.pool)
            .await?;
        }
        let _ = self.cipher.set(cipher);
        Ok(())
    }

    async fn load_gallery(&self, c: &mut PgConnection) -> Result<Loaded> {
        let cipher = self.cipher()?;
        let rows: Vec<(i64, i64, Vec<u8>, Vec<u8>)> =
            sqlx::query_as("SELECT id, person_id, nonce, embedding FROM faces WHERE model = $1 ORDER BY person_id, id")
                .bind(&self.model)
                .fetch_all(&mut *c)
                .await?;
        let mut gallery = Vec::with_capacity(rows.len());
        for (id, person_id, nonce, sealed) in rows {
            match cipher.open_embedding(crypto::Slot::Face(id), &nonce, &sealed) {
                Ok(embedding) => gallery.push(cctv_core::GalleryEntry {
                    person_id,
                    embedding,
                }),
                Err(e) => tracing::error!(face = id, "skipping a damaged face: {e}"),
            }
        }
        let people: Vec<(i64, Option<String>, Option<i64>, bool, Option<String>)> = sqlx::query_as(
            "SELECT id, name, temp_no, registered, (SELECT l.color FROM person_labels pl JOIN labels l ON l.id = pl.label_id
                                           WHERE pl.person_id = people.id ORDER BY l.id LIMIT 1)
             FROM people WHERE erased_at IS NULL",
        )
        .fetch_all(&mut *c)
        .await?;
        let directory = people
            .into_iter()
            .map(|(id, name, temp_no, registered, color)| {
                (
                    id,
                    PersonLabel {
                        name,
                        temp_no,
                        registered,
                        color,
                    },
                )
            })
            .collect();
        Ok((gallery, directory))
    }
}

impl Store {
    /// Lists files before they are written; see the `trash` table.
    pub(crate) async fn announce_files(&self, location: i64, paths: &[String]) -> Result<()> {
        query(
            "INSERT INTO trash(location_id, path, not_before) SELECT $1, unnest($2::text[]), now() + interval '1 hour'",
        )
        .bind(location)
        .bind(paths)
        .execute(self.db()?)
        .await?;
        Ok(())
    }

    /// Deletes files due for deletion. Failures stay listed, as do files on
    /// disks that are not mounted.
    pub(crate) async fn empty_trash(&self) -> Result<()> {
        for l in self.present().await? {
            loop {
                let paths: Vec<String> = query_scalar(
                    "SELECT path FROM trash WHERE location_id = $1 AND not_before <= now() ORDER BY not_before LIMIT 500",
                )
                .bind(l.id)
                .fetch_all(self.db()?)
                .await?;
                let listed = paths.len();
                if listed == 0 {
                    break;
                }
                let at = l.clone();
                let done = self
                    .blocking(move |_| {
                        let old = Utc::now() - Duration::days(2);
                        let mut done = vec![];
                        for p in paths {
                            // Asked each time: a disk that just went away has
                            // not lost its files.
                            ensure!(
                                at.is_present(),
                                "{} is not mounted any more",
                                at.dir.root().display()
                            );
                            match at.dir.delete(&p) {
                                Ok(()) => {
                                    // Not today's: capture may be about to use it.
                                    if recordings::day_of(&p).is_some_and(|d| d < old.date_naive())
                                    {
                                        at.dir.prune_parents(&p);
                                    }
                                    done.push(p);
                                }
                                Err(e) => {
                                    tracing::error!(
                                        path = p,
                                        error = format!("{e:#}"),
                                        "could not delete a file; will retry"
                                    )
                                }
                            }
                        }
                        Ok(done)
                    })
                    .await?;
                query("DELETE FROM trash WHERE location_id = $1 AND path = ANY($2)")
                    .bind(l.id)
                    .bind(&done)
                    .execute(self.db()?)
                    .await?;
                if done.len() < listed || listed < 500 {
                    break;
                }
            }
        }
        Ok(())
    }
}

/// Lists files for deletion now.
pub(crate) async fn trash(c: &mut PgConnection, files: &[FileRef]) -> Result<()> {
    if !files.is_empty() {
        let (locations, paths): (Vec<i64>, Vec<&str>) =
            files.iter().map(|f| (f.0, f.1.as_str())).unzip();
        query(
            "INSERT INTO trash(location_id, path, not_before)
             SELECT DISTINCT l, p, now() FROM unnest($1::bigint[], $2::text[]) x(l, p)
             ON CONFLICT (location_id, path) DO UPDATE SET not_before = excluded.not_before",
        )
        .bind(locations)
        .bind(paths)
        .execute(c)
        .await?;
    }
    Ok(())
}

pub(crate) async fn untrash(c: &mut PgConnection, location: i64, paths: &[String]) -> Result<()> {
    query("DELETE FROM trash WHERE location_id = $1 AND path = ANY($2)")
        .bind(location)
        .bind(paths)
        .execute(c)
        .await?;
    Ok(())
}

/// The API shows milliseconds; store no more than that, so that cursors and
/// ranges built from its output are exact.
pub(crate) fn ms(t: DateTime<Utc>) -> DateTime<Utc> {
    t.trunc_subsecs(3)
}

/// The number of an unregistered visitor in a search: `12`, `#12`, `미등록 #12`.
pub(crate) fn number_in(q: &str) -> Option<i64> {
    q.rsplit('#').next()?.trim().parse().ok()
}

pub(crate) fn like(q: &str) -> String {
    format!(
        "%{}%",
        q.replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    )
}
