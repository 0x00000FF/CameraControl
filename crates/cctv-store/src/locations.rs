//! Directories that hold footage. After a move the old ones stay in use for
//! what is in them. Each carries a marker file with an id the database knows:
//! without it the disk is not mounted, and nothing may be written or deleted.
use crate::{
    Error, HoldReason, Result, Store, backup, files,
    files::{DataDir, Disk},
    hold::set_hold,
    passages, people, recordings, timeline,
};
use anyhow::Context;
use sqlx::{query, query_as, query_scalar};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) struct Location {
    pub id: i64,
    pub dir: DataDir,
    marker: String,
}

pub(crate) type Locations = HashMap<i64, Arc<Location>>;

impl Location {
    pub fn is_present(&self) -> bool {
        self.dir
            .marker()
            .is_ok_and(|m| m.as_deref() == Some(&self.marker))
    }
}

/// Enough to finish the open file and for the database to go on, should it
/// share the disk.
const STOP_BELOW: u64 = 500_000_000;

/// The disk in use. All in bytes; the last three are levels of free space.
#[derive(Debug, Clone, Copy)]
pub struct Space {
    pub total: u64,
    pub free: u64,
    /// Below it the oldest footage is deleted, unless deletion is paused.
    pub cleanup_below: u64,
    /// Below it recording has to stop.
    pub stop_below: u64,
    /// From here on it may go on again.
    pub resume_at: u64,
}

/// State of the directory in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageState {
    /// None chosen.
    Unset,
    Ready,
    /// Chosen, but its marker is missing: most likely not mounted.
    Missing(PathBuf),
}

fn missing(dir: &Path) -> Error {
    Error::StorageUnavailable(format!(
        "{} is not mounted (its marker file is missing)",
        dir.display()
    ))
}

impl Store {
    pub(crate) async fn load_locations(&self) -> Result<()> {
        let rows: Vec<(i64, String, String)> = query_as("SELECT id, path, marker FROM locations")
            .fetch_all(&self.0.pool)
            .await?;
        let map = rows
            .into_iter()
            .map(|(id, path, marker)| {
                (
                    id,
                    Arc::new(Location {
                        id,
                        dir: DataDir::new(path.into()),
                        marker,
                    }),
                )
            })
            .collect();
        self.0.locations.store(Arc::new(map));
        Ok(())
    }

    /// Makes `path` the directory for new footage. It must lie below the
    /// storage roots and be writable. Fails with `StorageUnavailable` if it is
    /// known but not mounted, and then remains the chosen one.
    pub async fn use_directory(&self, path: &Path) -> Result<()> {
        let roots = self.0.roots.clone();
        let given = path.to_owned();
        // `provision` may have added one from another process.
        self.load_locations().await?;
        let known = self
            .0
            .locations
            .load()
            .values()
            .find(|l| l.dir.root() == path)
            .cloned();
        if let Some(l) = known
            && self.checked(l.clone()).await.is_err()
        {
            self.0.active.store(Some(l));
            return Err(missing(path));
        }
        let key = self.0.key_file.clone();
        let (dir, marker) = self
            .blocking(move |_| {
                let real = roots
                    .check_storage(&given)
                    .with_context(|| format!("{}", given.display()))?;
                // Whoever takes the disk must not get the key with it.
                if key.canonicalize().is_ok_and(|k| k.starts_with(&real)) {
                    return Err(crate::PathError::System.into());
                }
                let dir = DataDir::new(real);
                let marker = dir.marker()?;
                Ok((dir, marker))
            })
            .await?;
        let root = dir.root().to_owned();
        let shown = root
            .to_str()
            .context("the storage path is not UTF-8")?
            .to_owned();

        let locations = self.0.locations.load_full();
        for l in locations.values() {
            let nested = [recordings::DIR, "snapshots", timeline::DIR, backup::DIR]
                .iter()
                .any(|d| root.starts_with(l.dir.root().join(d)));
            if nested {
                return Err(Error::Conflict("inside_storage"));
            }
        }
        let by_path = locations.values().find(|l| l.dir.root() == root);
        let by_marker = locations
            .values()
            .find(|l| marker.as_ref() == Some(&l.marker));
        let id = match (by_path, by_marker, marker) {
            (Some(a), Some(b), _) if a.id == b.id => a.id,
            (Some(l), ..) => {
                self.0.active.store(Some(l.clone()));
                return Err(missing(&root));
            }
            // A known disk, now mounted elsewhere.
            (None, Some(l), _) => {
                let old = l.clone();
                if self.blocking(move |_| Ok(old.is_present())).await? {
                    return Err(Error::Conflict("copied_storage"));
                }
                query("UPDATE locations SET path = $2 WHERE id = $1")
                    .bind(l.id)
                    .bind(&shown)
                    .execute(self.db()?)
                    .await?;
                l.id
            }
            // Unknown: new, or left from a lost database, whose recordings
            // will then be indexed again.
            (None, None, found) => {
                let marker = match found {
                    Some(m) => {
                        tracing::warn!(
                            path = shown,
                            "the directory holds footage unknown to this database"
                        );
                        m
                    }
                    None => {
                        let m = files::random_name()?;
                        let (d, id) = (dir.clone(), m.clone());
                        self.blocking(move |_| d.set_marker(&id)).await?;
                        m
                    }
                };
                let d = dir.clone();
                let holds_footage = self
                    .blocking(move |_| {
                        Ok(d.walk(recordings::DIR)?.iter().any(|p| p.ends_with(".mp4")))
                    })
                    .await?;
                let mut tx = self.db()?.begin().await?;
                if holds_footage {
                    // Or the next upkeep would delete what is past its time
                    // before anybody has seen it.
                    set_hold(&mut tx, HoldReason::Reinstalled).await?;
                }
                let id =
                    query_scalar("INSERT INTO locations(path, marker, created_at) VALUES ($1,$2,now()) RETURNING id")
                        .bind(&shown)
                        .bind(marker)
                        .fetch_one(&mut *tx)
                        .await?;
                tx.commit().await?;
                id
            }
        };
        self.load_locations().await?;
        let l = self
            .0
            .locations
            .load()
            .get(&id)
            .cloned()
            .ok_or(Error::NotFound)?;
        let d = l.dir.clone();
        self.blocking(move |_| {
            for sub in [recordings::DIR, passages::DIR, people::DIR, timeline::DIR] {
                d.ensure_dir(sub)?;
            }
            Ok(())
        })
        .await?;
        self.0.active.store(Some(l));
        Ok(())
    }

    /// Forgets the chosen directory; nothing is written any more.
    pub fn use_no_directory(&self) {
        self.0.active.store(None);
    }

    pub async fn storage_state(&self) -> Result<StorageState> {
        self.blocking(|i| {
            Ok(match i.active.load_full() {
                None => StorageState::Unset,
                // The path is checked again, not only when it was chosen.
                Some(l)
                    if l.is_present()
                        && i.roots
                            .resolve(l.dir.root())
                            .is_ok_and(|p| p == l.dir.root()) =>
                {
                    StorageState::Ready
                }
                Some(l) => StorageState::Missing(l.dir.root().to_owned()),
            })
        })
        .await
    }

    /// Size and free space of the disk in use.
    pub async fn disk(&self) -> Result<Disk> {
        let l = self.active().await?;
        let mut d = self.blocking(move |_| l.dir.disk()).await?;
        if let Some(free) = self.0.pretended_free.load().as_deref() {
            d.free = *free;
        }
        Ok(d)
    }

    #[doc(hidden)]
    pub fn pretend_free(&self, bytes: Option<u64>) {
        self.0.pretended_free.store(bytes.map(Arc::new));
    }

    /// The disk in use, and what happens at which level.
    pub async fn space(&self) -> Result<Space> {
        let Disk { total, free } = self.disk().await?;
        let cleanup_below = crate::retention::wanted_free(self.0.limits.load().min_free, total);
        // Well below the cleanup, so that it always comes first.
        let stop_below = STOP_BELOW.min(cleanup_below / 4);
        Ok(Space {
            total,
            free,
            cleanup_below,
            stop_below,
            resume_at: stop_below * 2,
        })
    }

    /// The directory in use, if it is mounted.
    pub(crate) async fn active(&self) -> Result<Arc<Location>> {
        let l = self
            .0
            .active
            .load_full()
            .ok_or_else(|| Error::StorageUnavailable("no directory chosen".into()))?;
        self.checked(l).await
    }

    pub(crate) async fn location(&self, id: i64) -> Result<Arc<Location>> {
        let l = self
            .0
            .locations
            .load()
            .get(&id)
            .cloned()
            .ok_or(Error::NotFound)?;
        self.checked(l).await
    }

    async fn checked(&self, l: Arc<Location>) -> Result<Arc<Location>> {
        let x = l.clone();
        if self.blocking(move |_| Ok(x.is_present())).await? {
            Ok(l)
        } else {
            Err(missing(l.dir.root()))
        }
    }

    /// All directories that are mounted.
    pub(crate) async fn present(&self) -> Result<Vec<Arc<Location>>> {
        let all: Vec<_> = self.0.locations.load().values().cloned().collect();
        self.blocking(move |_| Ok(all.into_iter().filter(|l| l.is_present()).collect()))
            .await
    }
}
